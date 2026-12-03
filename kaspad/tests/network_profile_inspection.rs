use kaspa_consensus_core::config::params::{BlockrateParams, SIMNET_GENESIS, TESTNET_GENESIS, TESTNET_PARAMS_SUFFIX};
use serde_json::Value;
use std::{fs, process::Command};

#[test]
fn print_and_reject_network_profiles_without_starting_the_daemon() {
    let directory = tempfile::tempdir().unwrap();
    let appdir = directory.path().join("node");
    let logdir = directory.path().join("logs");
    let overrides = directory.path().join("profile.json");
    let mut command = Command::new(env!("CARGO_BIN_EXE_kaspad"));
    command.args(["--inspect-network-profile", "--simnet", "--nodnsseed"]);
    command.arg(format!("--appdir={}", appdir.display()));
    command.arg(format!("--logdir={}", logdir.display()));
    command.arg(format!("--override-params-file={}", overrides.display()));
    fs::write(
        &overrides,
        serde_json::json!({"blockrate": BlockrateParams::new::<5>(), "skip_proof_of_work": false, "shielded_coinbase": false})
            .to_string(),
    )
    .unwrap();
    let valid = command.output().unwrap();
    assert!(valid.status.success(), "{}", String::from_utf8_lossy(&valid.stderr));
    let profile: Value = serde_json::from_slice(&valid.stdout).unwrap();
    assert_eq!(profile["network_id"], "simnet");
    assert_eq!(profile["configured_genesis_hash"], SIMNET_GENESIS.hash.to_string());
    assert_eq!(profile["target_time_per_block_ms"], 200);
    assert_eq!(profile["skip_proof_of_work"], false);
    assert_eq!(profile["dns_seeding_enabled"], false);
    assert!(!appdir.exists() && !logdir.exists());

    fs::write(&overrides, r#"{"pre_crescendo_target_time_per_block":0}"#).unwrap();
    let invalid = command.output().unwrap();
    assert!(!invalid.status.success());
    assert!(String::from_utf8_lossy(&invalid.stderr).contains("pre_crescendo_target_time_per_block"));
    assert!(!appdir.exists() && !logdir.exists());
}

#[test]
fn inspect_uses_configured_override_unless_the_cli_supplies_one() {
    let directory = tempfile::tempdir().unwrap();
    let root = directory.path();
    let config = root.join("kaspad.toml");
    fs::write(&config, "simnet = true\noverride-params-file = 'file-profile.json'\n").unwrap();
    fs::write(root.join("file-profile.json"), r#"{"skip_proof_of_work":false}"#).unwrap();
    fs::write(root.join("cli-profile.json"), "{}").unwrap();

    let mut command = Command::new(env!("CARGO_BIN_EXE_kaspad"));
    command.current_dir(root).args(["--configfile", "kaspad.toml", "--inspect-network-profile"]);
    let from_config = command.output().unwrap();
    assert!(from_config.status.success(), "{}", String::from_utf8_lossy(&from_config.stderr));
    let profile: Value = serde_json::from_slice(&from_config.stdout).unwrap();
    assert_eq!(profile["network_id"], "simnet");
    assert_eq!(profile["skip_proof_of_work"], false);

    let from_cli = command.arg("--override-params-file=cli-profile.json").output().unwrap();
    assert!(from_cli.status.success(), "{}", String::from_utf8_lossy(&from_cli.stderr));
    let profile: Value = serde_json::from_slice(&from_cli.stdout).unwrap();
    assert_eq!(profile["skip_proof_of_work"], true);
}

#[test]
fn conflicting_effective_network_selectors_fail_before_startup_or_inspection() {
    let directory = tempfile::tempdir().unwrap();
    let root = directory.path();
    fs::write(root.join("kaspad.toml"), "simnet = true\n").unwrap();

    for arguments in [&["--simnet", "--devnet"][..], &["--configfile", "kaspad.toml", "--devnet"][..]] {
        for mode in [&[][..], &["--inspect-network-profile"][..]] {
            let output = Command::new(env!("CARGO_BIN_EXE_kaspad"))
                .current_dir(root)
                .args(["--appdir=node", "--logdir=logs"])
                .args(arguments)
                .args(mode)
                .output()
                .unwrap();
            assert_eq!(output.status.code(), Some(1));
            assert!(String::from_utf8_lossy(&output.stdout).contains("Only one of testnet, devnet, or simnet may be enabled"));
            assert!(!root.join("node").exists() && !root.join("logs").exists());
        }
    }
}

#[test]
fn inspect_reports_the_daemons_effective_dns_seeding_policy() {
    let cases: &[(&[&str], bool)] = &[
        (&[], true),
        (&["--simnet"], false),
        (&["--nodnsseed"], false),
        (&["--connect=127.0.0.1:19111"], false),
        (&["--outpeers=0"], false),
    ];
    for &(flags, enabled) in cases {
        let result = Command::new(env!("CARGO_BIN_EXE_kaspad")).arg("--inspect-network-profile").args(flags).output().unwrap();
        assert!(result.status.success(), "{flags:?}: {}", String::from_utf8_lossy(&result.stderr));
        let profile: Value = serde_json::from_slice(&result.stdout).unwrap();
        assert_eq!(profile["dns_seeding_enabled"], enabled, "{flags:?}");
    }
}

#[test]
fn unsupported_testnet_suffix_fails_before_startup_or_inspection() {
    let directory = tempfile::tempdir().unwrap();
    let root = directory.path();
    let unsupported_suffix = TESTNET_PARAMS_SUFFIX + 1;
    let unsupported_flag = format!("--netsuffix={unsupported_suffix}");
    let supported_flag = format!("--netsuffix={TESTNET_PARAMS_SUFFIX}");
    fs::write(root.join("kaspad.toml"), format!("testnet = true\nnetsuffix = {unsupported_suffix}\n")).unwrap();

    for arguments in [&["--testnet", unsupported_flag.as_str()][..], &["--configfile", "kaspad.toml"][..]] {
        for mode in [&[][..], &["--inspect-network-profile"][..]] {
            let output = Command::new(env!("CARGO_BIN_EXE_kaspad"))
                .current_dir(root)
                .args(["--appdir=node", "--logdir=logs"])
                .args(arguments)
                .args(mode)
                .output()
                .unwrap();
            assert_eq!(output.status.code(), Some(1));
            assert!(String::from_utf8_lossy(&output.stdout).contains(&format!("Unsupported Testnet suffix {unsupported_suffix}")));
            assert!(!root.join("node").exists() && !root.join("logs").exists());
        }
    }

    // The effective CLI value can still override an unsupported file value.
    let corrected = Command::new(env!("CARGO_BIN_EXE_kaspad"))
        .current_dir(root)
        .args(["--configfile", "kaspad.toml", "--inspect-network-profile"])
        .arg(supported_flag)
        .output()
        .unwrap();
    assert!(corrected.status.success(), "{}", String::from_utf8_lossy(&corrected.stdout));
    let profile: Value = serde_json::from_slice(&corrected.stdout).unwrap();
    assert_eq!(profile["network_id"], format!("testnet-{TESTNET_PARAMS_SUFFIX}"));
    assert_eq!(profile["configured_genesis_hash"], TESTNET_GENESIS.hash.to_string());
}

#[test]
fn retention_minimum_is_checked_before_startup_or_inspection() {
    let directory = tempfile::tempdir().unwrap();
    let root = directory.path();
    fs::write(root.join("retention.toml"), "simnet = true\nretention-period-days = 1.0\n").unwrap();

    for arguments in [&["--simnet", "--retention-period-days=1"][..], &["--configfile", "retention.toml"][..]] {
        for mode in [&[][..], &["--inspect-network-profile"][..]] {
            let output = Command::new(env!("CARGO_BIN_EXE_kaspad"))
                .current_dir(root)
                .args(["--appdir=node", "--nologfiles"])
                .args(arguments)
                .args(mode)
                .output()
                .unwrap();
            assert_eq!(output.status.code(), Some(1));
            let diagnostic = if mode.is_empty() { &output.stdout } else { &output.stderr };
            let diagnostic = String::from_utf8_lossy(diagnostic);
            assert!(diagnostic.contains("--retention-period-days must be at least 2 days on non-archival nodes"), "{diagnostic}");
            assert!(!root.join("node").exists());
        }
    }

    for accepted in ["--retention-period-days=2", "--archival"] {
        let output = Command::new(env!("CARGO_BIN_EXE_kaspad"))
            .current_dir(root)
            .args(["--configfile", "retention.toml", "--inspect-network-profile", accepted])
            .output()
            .unwrap();
        assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
        let profile: Value = serde_json::from_slice(&output.stdout).unwrap();
        assert_eq!(profile["network_id"], "simnet");
    }
}

#[test]
fn retention_duration_must_fit_the_timestamp_representation() {
    let directory = tempfile::tempdir().unwrap();
    let root = directory.path();
    fs::write(root.join("retention.toml"), "simnet = true\nretention-period-days = inf\n").unwrap();

    for arguments in [&["--simnet", "--retention-period-days=1e20"][..], &["--configfile", "retention.toml"][..]] {
        for mode in [&[][..], &["--inspect-network-profile"][..]] {
            let output = Command::new(env!("CARGO_BIN_EXE_kaspad"))
                .current_dir(root)
                .args(["--appdir=node", "--nologfiles"])
                .args(arguments)
                .args(mode)
                .output()
                .unwrap();
            assert_eq!(output.status.code(), Some(1));
            let diagnostic = String::from_utf8_lossy(if mode.is_empty() { &output.stdout } else { &output.stderr });
            assert!(
                diagnostic.contains("--retention-period-days must be finite and fit in a 64-bit millisecond duration"),
                "{diagnostic}"
            );
            assert!(!root.join("node").exists());
        }
    }
}
