use kaspa_consensus_core::config::params::{BlockrateParams, OverrideParams, SIMNET_PARAMS};

fn main() -> Result<(), serde_json::Error> {
    let profile = serde_json::json!({
        "skip_proof_of_work": false,
        "shielded_coinbase": false,
        "blockrate": BlockrateParams::new::<5>(),
    });
    let overrides: OverrideParams = serde_json::from_value(profile.clone())?;
    let effective = SIMNET_PARAMS.override_params(overrides);
    assert_eq!(effective.target_time_per_block(), 200);
    assert_eq!(effective.bps_history().after(), 5);
    assert!(!effective.skip_proof_of_work);
    assert!(!effective.shielded_coinbase);
    println!("{}", serde_json::to_string_pretty(&profile)?);
    Ok(())
}
