//! Isolated unified Simnet candidate (feature `unified-simnet-candidate`). TEST ONLY.
//!
//! One switch, `--unified-simnet-candidate`, turns on together, on Simnet only:
//! - the finite emission schedule (29B cap, 90/10 Bootstrap for units 1..=1,500, then 90/8/2),
//!   from genesis, with the mergeset-blue ordinal reward rule (M-7, base 0);
//! - the H-2 V2 incremental issuance state rule (mandatory issuance commitment in every coinbase).
//!
//! KRNs: the node has no KRN registration format yet (owner decision R1), so no KRN can register
//! and the 8 % share never starts: after unit 1,500 the split stays 90/10 ("Bootstrap
//! continues") exactly as the approved rules say for a chain with no qualified KRN. The KRN state
//! machine and its reward draw are exercised by `kcade-krn-demo` and the consensus tests.
//!
//! The Development Treasury and Community Fund destinations are never defaulted: the operator
//! passes both as Simnet addresses, and the node refuses to start without them. A candidate node
//! follows different consensus rules from a plain Simnet node, so the two cannot share a chain.

use crate::args::Args;
use kaspa_addresses::{Address, Prefix};
use kaspa_consensus_core::config::params::{FiniteEmissionParams, Params, RewardSlotRule};
use kaspa_txscript::pay_to_address_script;

/// Reward-ordinal base: units are counted from genesis.
pub const CANDIDATE_BASE_BLUE_SCORE: u64 = 0;

/// Applies the candidate rules to `params` when the switch is on; returns them unchanged otherwise.
pub fn apply_to_params(args: &Args, mut params: Params) -> Result<Params, String> {
    if !args.unified_simnet_candidate {
        if args.candidate_developer_address.is_some() || args.candidate_community_address.is_some() {
            return Err("--candidate-developer-address and --candidate-community-address need --unified-simnet-candidate".into());
        }
        return Ok(params);
    }
    if !args.simnet {
        return Err("--unified-simnet-candidate is allowed on Simnet only".into());
    }
    let prefix = Prefix::from(args.network());
    let destination = |flag: &str, value: &Option<String>| -> Result<_, String> {
        let text = value.as_deref().ok_or_else(|| format!("--unified-simnet-candidate needs {flag}=<simnet address>"))?;
        let address = Address::try_from(text).map_err(|err| format!("{flag}: {err}"))?;
        if address.prefix != prefix {
            return Err(format!("{flag}: expected a {prefix} address, got {}", address.prefix));
        }
        Ok(pay_to_address_script(&address))
    };
    let developer = destination("--candidate-developer-address", &args.candidate_developer_address)?;
    let community = destination("--candidate-community-address", &args.candidate_community_address)?;
    if developer == community {
        return Err("the developer and community destinations must differ".into());
    }
    params.finite_emission = FiniteEmissionParams {
        activation_daa_score: Some(0),
        developer_destination: Some(developer),
        community_destination: Some(community),
        slot_rule: RewardSlotRule::MergesetBlueOrdinal { base_blue_score: CANDIDATE_BASE_BLUE_SCORE },
    };
    Ok(params)
}

/// Fields added to `--inspect-network-profile` so a package can check what it ships.
pub fn profile_fields(args: &Args, params: &Params) -> serde_json::Value {
    let fe = &params.finite_emission;
    serde_json::json!({
        "enabled": args.unified_simnet_candidate,
        "finite_emission_active": fe.is_active(0),
        "reward_slot_rule": match fe.slot_rule {
            RewardSlotRule::DaaScore => "daa_score".to_string(),
            RewardSlotRule::MergesetBlueOrdinal { base_blue_score } => format!("mergeset_blue_ordinal(base={base_blue_score})"),
        },
        "h2_v2_issuance_state_mandatory": args.unified_simnet_candidate,
        "krn_registration": "unavailable (format R1 not decided); 8% share never starts",
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use kaspa_addresses::Version;

    fn simnet_args() -> Args {
        Args { simnet: true, ..Args::default() }
    }

    fn address(prefix: Prefix, byte: u8) -> String {
        Address::new(prefix, Version::PubKey, &[byte; 32]).to_string()
    }

    #[test]
    fn unified_candidate_is_off_by_default_and_fails_closed() {
        let args = simnet_args();
        let params: Params = args.network().into();
        assert_eq!(apply_to_params(&args, params.clone()).unwrap().finite_emission.activation_daa_score, None);

        let sim = Prefix::from(args.network());
        let stray = Args { candidate_developer_address: Some(address(sim, 1)), ..simnet_args() };
        assert!(apply_to_params(&stray, params.clone()).is_err(), "addresses without the switch are refused");

        let missing = Args { unified_simnet_candidate: true, ..simnet_args() };
        assert!(apply_to_params(&missing, params.clone()).unwrap_err().contains("--candidate-developer-address"));

        let same = Args {
            unified_simnet_candidate: true,
            candidate_developer_address: Some(address(sim, 1)),
            candidate_community_address: Some(address(sim, 1)),
            ..simnet_args()
        };
        assert!(apply_to_params(&same, params.clone()).is_err());

        let wrong_prefix = Args {
            unified_simnet_candidate: true,
            candidate_developer_address: Some(address(Prefix::Mainnet, 1)),
            candidate_community_address: Some(address(sim, 2)),
            ..simnet_args()
        };
        assert!(apply_to_params(&wrong_prefix, params.clone()).unwrap_err().contains("expected"));

        let testnet = Args { simnet: false, testnet: true, unified_simnet_candidate: true, ..Args::default() };
        assert!(apply_to_params(&testnet, testnet.network().into()).unwrap_err().contains("Simnet only"));
    }

    #[test]
    fn unified_candidate_sets_the_approved_schedule_from_genesis() {
        let args = simnet_args();
        let sim = Prefix::from(args.network());
        let on = Args {
            unified_simnet_candidate: true,
            candidate_developer_address: Some(address(sim, 1)),
            candidate_community_address: Some(address(sim, 2)),
            ..simnet_args()
        };
        let params = apply_to_params(&on, args.network().into()).unwrap();
        let fe = &params.finite_emission;
        assert!(fe.is_active(0));
        assert_eq!(fe.slot_rule, RewardSlotRule::MergesetBlueOrdinal { base_blue_score: 0 });
        assert_ne!(fe.developer_destination, fe.community_destination);
        let profile = profile_fields(&on, &params);
        assert_eq!(profile["finite_emission_active"], true);
        assert_eq!(profile["h2_v2_issuance_state_mandatory"], true);
    }
}
