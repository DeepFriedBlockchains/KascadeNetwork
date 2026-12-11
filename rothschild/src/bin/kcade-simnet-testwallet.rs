//! Disposable-key transparent test wallet for the isolated KASCADE private Simnet MVP.
//!
//! TEST ONLY. Keys are generated locally, written in plain text and must never hold value.
//! The tool refuses every network other than Simnet, so it cannot produce a mainnet or
//! testnet transaction. It talks to one local node over gRPC and uses the consensus
//! signing, mass and script code from this repository.
//!
//! Exit codes: 0 ok, 2 usage/input error, 3 RPC unavailable, 4 insufficient mature funds,
//! 5 node rejected the transaction, 6 timeout waiting for settlement.

use std::{
    path::{Path, PathBuf},
    process::ExitCode,
    time::{Duration, Instant},
};

use clap::{Parser, Subcommand};
use kaspa_addresses::{Address, Prefix, Version};
use kaspa_consensus_core::{
    config::params::SIMNET_PARAMS,
    constants::{SOMPI_PER_KASPA, TX_VERSION},
    mass::MassCalculator,
    sign::{sign, verify},
    subnets::SUBNETWORK_ID_NATIVE,
    tx::{
        ComputeCommit, MutableTransaction, Transaction, TransactionId, TransactionInput, TransactionOutpoint, TransactionOutput,
        UtxoEntry,
    },
};
use kaspa_grpc_client::GrpcClient;
use kaspa_rpc_core::{api::rpc::RpcApi, notify::mode::NotificationMode};
use kaspa_txscript::pay_to_address_script;
use secp256k1::Keypair;
use serde_json::json;

/// Minimum relay fee of the node's mempool, in kazmi per 1000 grams (mining/src/mempool/config.rs).
const MINIMUM_RELAY_FEE_PER_KG: u64 = 100_000;
/// Fee margin over the computed relay minimum, in percent.
const FEE_MARGIN_PERCENT: u64 = 10;
/// Standard per-dimension transaction mass cap enforced by the mempool.
const MAXIMUM_STANDARD_MASS: u64 = 100_000;
const MAX_INPUTS: usize = 64;

#[derive(Parser)]
#[command(name = "kcade-simnet-testwallet", about = "TEST ONLY disposable-key transparent wallet for the private KASCADE Simnet")]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Generate a disposable Simnet key and write it (plain text, mode 0600) to --out.
    Keygen {
        #[arg(long)]
        out: PathBuf,
    },
    /// Print the address of a key file.
    Address {
        #[arg(long)]
        key: PathBuf,
    },
    /// Show mature, immature and total balance of an address (requires --utxoindex on the node).
    Balance {
        #[arg(long, default_value = "127.0.0.1:19110")]
        rpc: String,
        #[arg(long)]
        address: String,
        /// Native profile JSON used by the node; its blockrate.coinbase_maturity is used when present.
        #[arg(long)]
        profile: Option<PathBuf>,
    },
    /// Build, sign, locally verify and submit a transparent spend from --key to --to.
    Send {
        #[arg(long, default_value = "127.0.0.1:19110")]
        rpc: String,
        #[arg(long)]
        key: PathBuf,
        #[arg(long)]
        to: String,
        /// Amount in KCADE test units (decimal, up to 8 fractional digits).
        #[arg(long)]
        amount: String,
        #[arg(long)]
        profile: Option<PathBuf>,
        /// Build and sign but do not submit.
        #[arg(long)]
        dry_run: bool,
    },
    /// Print node identity, sync state and DAG summary as JSON (read-only).
    Info {
        #[arg(long, default_value = "127.0.0.1:19110")]
        rpc: String,
    },
    /// Wait until output --index of --txid is in the UTXO set of --address with --confirmations.
    Wait {
        #[arg(long, default_value = "127.0.0.1:19110")]
        rpc: String,
        #[arg(long)]
        txid: String,
        #[arg(long)]
        address: String,
        #[arg(long, default_value_t = 0)]
        index: u32,
        #[arg(long, default_value_t = 10)]
        confirmations: u64,
        #[arg(long, default_value_t = 120)]
        timeout_secs: u64,
    },
}

#[derive(Debug)]
enum WalletError {
    Usage(String),
    Rpc(String),
    Funds(String),
    Rejected(String),
    Timeout(String),
}

impl WalletError {
    fn code(&self) -> u8 {
        match self {
            WalletError::Usage(_) => 2,
            WalletError::Rpc(_) => 3,
            WalletError::Funds(_) => 4,
            WalletError::Rejected(_) => 5,
            WalletError::Timeout(_) => 6,
        }
    }
    fn kind(&self) -> &'static str {
        match self {
            WalletError::Usage(_) => "usage",
            WalletError::Rpc(_) => "rpc_unavailable",
            WalletError::Funds(_) => "insufficient_mature_funds",
            WalletError::Rejected(_) => "rejected",
            WalletError::Timeout(_) => "timeout",
        }
    }
    fn message(&self) -> &str {
        match self {
            WalletError::Usage(m)
            | WalletError::Rpc(m)
            | WalletError::Funds(m)
            | WalletError::Rejected(m)
            | WalletError::Timeout(m) => m,
        }
    }
}

type Result<T> = std::result::Result<T, WalletError>;

fn parse_simnet_address(text: &str) -> Result<Address> {
    let address = Address::try_from(text).map_err(|e| WalletError::Usage(format!("invalid address {text:?}: {e}")))?;
    if address.prefix != Prefix::Simnet {
        return Err(WalletError::Usage(format!("wrong network: {text:?} is not a Simnet address; this tool is Simnet-only")));
    }
    if address.version != Version::PubKey {
        return Err(WalletError::Usage(format!("unsupported address version {:?}; only Schnorr P2PK is supported", address.version)));
    }
    Ok(address)
}

fn parse_amount(text: &str) -> Result<u64> {
    let bad = || WalletError::Usage(format!("invalid amount {text:?}: use a positive decimal with at most 8 fractional digits"));
    let (whole, frac) = text.split_once('.').unwrap_or((text, ""));
    if whole.is_empty() && frac.is_empty() || frac.len() > 8 || !whole.chars().chain(frac.chars()).all(|c| c.is_ascii_digit()) {
        return Err(bad());
    }
    let whole: u64 = if whole.is_empty() { 0 } else { whole.parse().map_err(|_| bad())? };
    let frac: u64 = format!("{frac:0<8}").parse().map_err(|_| bad())?;
    let value = whole.checked_mul(SOMPI_PER_KASPA).and_then(|v| v.checked_add(frac)).ok_or_else(bad)?;
    if value == 0 {
        return Err(bad());
    }
    Ok(value)
}

fn format_amount(kazmi: u64) -> String {
    format!("{}.{:08}", kazmi / SOMPI_PER_KASPA, kazmi % SOMPI_PER_KASPA)
}

fn coinbase_maturity(profile: Option<&Path>) -> Result<u64> {
    let Some(path) = profile else { return Ok(SIMNET_PARAMS.coinbase_maturity()) };
    let text =
        std::fs::read_to_string(path).map_err(|e| WalletError::Usage(format!("cannot read profile {}: {e}", path.display())))?;
    let value: serde_json::Value =
        serde_json::from_str(&text).map_err(|e| WalletError::Usage(format!("profile {} is not JSON: {e}", path.display())))?;
    match value.pointer("/blockrate/coinbase_maturity") {
        Some(v) => v.as_u64().ok_or_else(|| WalletError::Usage("profile blockrate.coinbase_maturity is not an integer".into())),
        None => Ok(SIMNET_PARAMS.coinbase_maturity()),
    }
}

fn load_key(path: &Path) -> Result<(Keypair, Address)> {
    let text = std::fs::read_to_string(path).map_err(|e| WalletError::Usage(format!("cannot read key {}: {e}", path.display())))?;
    let value: serde_json::Value =
        serde_json::from_str(&text).map_err(|e| WalletError::Usage(format!("key file {} is not JSON: {e}", path.display())))?;
    if value.get("network").and_then(|v| v.as_str()) != Some("simnet") {
        return Err(WalletError::Usage("key file is not a Simnet test key".into()));
    }
    let hex = value
        .get("private_key_hex")
        .and_then(|v| v.as_str())
        .ok_or_else(|| WalletError::Usage("key file lacks private_key_hex".into()))?;
    let mut bytes = [0u8; 32];
    faster_hex::hex_decode(hex.as_bytes(), &mut bytes)
        .map_err(|_| WalletError::Usage("private_key_hex is not 32 hex bytes".into()))?;
    let keypair = Keypair::from_seckey_slice(secp256k1::SECP256K1, &bytes).map_err(|e| WalletError::Usage(format!("bad key: {e}")))?;
    let address = Address::new(Prefix::Simnet, Version::PubKey, &keypair.x_only_public_key().0.serialize());
    if let Some(stored) = value.get("address").and_then(|v| v.as_str())
        && stored != String::from(&address)
    {
        return Err(WalletError::Usage(format!(
            "key file address {stored:?} does not match its key ({}); was it written by a build with a different address identity?",
            String::from(&address)
        )));
    }
    Ok((keypair, address))
}

async fn connect(rpc: &str) -> Result<GrpcClient> {
    GrpcClient::connect_with_args(
        NotificationMode::Direct,
        format!("grpc://{rpc}"),
        None,
        false,
        None,
        false,
        Some(500_000),
        Default::default(),
    )
    .await
    .map_err(|e| WalletError::Rpc(format!("cannot reach node gRPC at {rpc}: {e}")))
}

struct Funds {
    virtual_daa_score: u64,
    mature: Vec<(TransactionOutpoint, UtxoEntry)>,
    immature: Vec<(TransactionOutpoint, UtxoEntry)>,
}

async fn funds(client: &GrpcClient, address: &Address, maturity: u64) -> Result<Funds> {
    let rpc_err = |e: kaspa_rpc_core::RpcError| WalletError::Rpc(e.to_string());
    let info = client.get_server_info().await.map_err(rpc_err)?;
    if !info.has_utxo_index {
        return Err(WalletError::Rpc("node runs without --utxoindex; balance queries are unavailable".into()));
    }
    if info.network_id.network_type != kaspa_consensus_core::network::NetworkType::Simnet {
        return Err(WalletError::Usage(format!("wrong network: node reports {}, this tool is Simnet-only", info.network_id)));
    }
    let virtual_daa_score = client.get_block_dag_info().await.map_err(rpc_err)?.virtual_daa_score;
    let entries = client.get_utxos_by_addresses(vec![address.clone()]).await.map_err(rpc_err)?;
    let (mut mature, mut immature) = (vec![], vec![]);
    for item in entries {
        let outpoint: TransactionOutpoint = item.outpoint.into();
        let entry: UtxoEntry = item.utxo_entry.into();
        if entry.is_coinbase && virtual_daa_score.saturating_sub(entry.block_daa_score) < maturity {
            immature.push((outpoint, entry));
        } else {
            mature.push((outpoint, entry));
        }
    }
    // Deterministic selection order: oldest first, then outpoint.
    mature.sort_by_key(|(o, e)| (e.block_daa_score, o.transaction_id, o.index));
    Ok(Funds { virtual_daa_score, mature, immature })
}

fn total(list: &[(TransactionOutpoint, UtxoEntry)]) -> u64 {
    list.iter().map(|(_, e)| e.amount).sum()
}

fn build_signed(
    keypair: Keypair,
    inputs: &[(TransactionOutpoint, UtxoEntry)],
    outputs: &[(u64, &Address)],
) -> MutableTransaction<Transaction> {
    let tx = Transaction::new_non_finalized(
        TX_VERSION,
        inputs
            .iter()
            .map(|(o, _)| TransactionInput {
                previous_outpoint: *o,
                signature_script: vec![],
                sequence: 0,
                compute_commit: ComputeCommit::SigopCount(1.into()),
            })
            .collect(),
        outputs.iter().map(|(value, address)| TransactionOutput::new(*value, pay_to_address_script(address))).collect(),
        0,
        SUBNETWORK_ID_NATIVE,
        0,
        vec![],
    );
    let mut signed = sign(MutableTransaction::with_entries(tx, inputs.iter().map(|(_, e)| e.clone()).collect()), keypair);
    signed.tx.finalize();
    signed
}

/// Returns the relay fee for the transaction's normalized non-contextual mass (plus margin) and its storage mass.
fn fee_and_storage_mass(tx: &MutableTransaction<Transaction>) -> Result<(u64, u64, u64)> {
    let calculator = MassCalculator::new_with_consensus_params(&SIMNET_PARAMS);
    let masses = calculator.calc_non_contextual_masses(&tx.tx);
    let cofactors = SIMNET_PARAMS.block_mass_cofactors();
    let fee_mass =
        [cofactors.before(), cofactors.after()].iter().map(|c| masses.compute_mass.max(masses.normalized_transient(c))).max().unwrap();
    let storage = calculator
        .calc_contextual_masses(&tx.as_verifiable())
        .ok_or_else(|| WalletError::Usage("storage mass is undefined for these outputs (an output is too small)".into()))?
        .storage_mass;
    let fee = (fee_mass * MINIMUM_RELAY_FEE_PER_KG).div_ceil(1000) * (100 + FEE_MARGIN_PERCENT) / 100;
    Ok((fee, fee_mass, storage))
}

async fn send(rpc: &str, key: &Path, to: &str, amount: &str, profile: Option<&Path>, dry_run: bool) -> Result<serde_json::Value> {
    let (keypair, from) = load_key(key)?;
    let destination = parse_simnet_address(to)?;
    let amount = parse_amount(amount)?;
    let maturity = coinbase_maturity(profile)?;
    let client = connect(rpc).await?;
    let funds = funds(&client, &from, maturity).await?;
    let mature_total = total(&funds.mature);

    // Select inputs and converge on a fee that covers the signed transaction's mass.
    let mut fee = 0u64;
    for _ in 0..8 {
        let mut selected = vec![];
        let mut selected_amount = 0u64;
        for item in funds.mature.iter() {
            if selected_amount >= amount + fee {
                break;
            }
            selected_amount += item.1.amount;
            selected.push(item.clone());
        }
        if selected_amount < amount + fee || selected.len() > MAX_INPUTS {
            return Err(WalletError::Funds(format!(
                "need {} KCADE (amount {} + fee {}), have {} mature and {} immature in {} coinbase outputs (maturity {} DAA)",
                format_amount(amount + fee),
                format_amount(amount),
                format_amount(fee),
                format_amount(mature_total),
                format_amount(total(&funds.immature)),
                funds.immature.len(),
                maturity
            )));
        }
        let change = selected_amount - amount - fee;
        let mut outputs = vec![(amount, &destination)];
        if change > 0 {
            outputs.push((change, &from));
        }
        let signed = build_signed(keypair, &selected, &outputs);
        let (required, fee_mass, storage_mass) = fee_and_storage_mass(&signed)?;
        if required > fee {
            fee = required;
            continue;
        }
        if storage_mass > MAXIMUM_STANDARD_MASS || fee_mass > MAXIMUM_STANDARD_MASS {
            return Err(WalletError::Usage(format!(
                "transaction is non-standard: storage mass {storage_mass}, fee mass {fee_mass} (cap {MAXIMUM_STANDARD_MASS}); avoid tiny amounts or change"
            )));
        }
        verify(&signed.as_verifiable()).map_err(|e| WalletError::Rejected(format!("local signature verification failed: {e}")))?;
        let txid = signed.id();
        let summary = json!({
            "txid": txid.to_string(),
            "from": String::from(&from),
            "to": String::from(&destination),
            "amount_kazmi": amount,
            "fee_kazmi": fee,
            "change_kazmi": change,
            "inputs": selected.iter().map(|(o, e)| json!({"outpoint": o.to_string(), "amount_kazmi": e.amount, "is_coinbase": e.is_coinbase, "block_daa_score": e.block_daa_score})).collect::<Vec<_>>(),
            "fee_mass": fee_mass,
            "storage_mass": storage_mass,
            "virtual_daa_score": funds.virtual_daa_score,
            "local_signature_verification": "ok",
            "submitted": !dry_run,
        });
        if !dry_run {
            let accepted = client
                .submit_transaction((&signed.tx).into(), false)
                .await
                .map_err(|e| WalletError::Rejected(format!("node rejected transaction {txid}: {e}")))?;
            if accepted != txid {
                return Err(WalletError::Rejected(format!("node returned txid {accepted}, expected {txid}")));
            }
        }
        return Ok(summary);
    }
    Err(WalletError::Usage("fee did not converge".into()))
}

async fn wait(rpc: &str, txid: &str, address: &str, index: u32, confirmations: u64, timeout: u64) -> Result<serde_json::Value> {
    let address = parse_simnet_address(address)?;
    let txid: TransactionId = txid.parse().map_err(|_| WalletError::Usage(format!("invalid txid {txid:?}")))?;
    let target = TransactionOutpoint::new(txid, index);
    let client = connect(rpc).await?;
    let started = Instant::now();
    let mut last = None;
    while started.elapsed() < Duration::from_secs(timeout) {
        let virtual_daa_score = client.get_block_dag_info().await.map_err(|e| WalletError::Rpc(e.to_string()))?.virtual_daa_score;
        let entries = client.get_utxos_by_addresses(vec![address.clone()]).await.map_err(|e| WalletError::Rpc(e.to_string()))?;
        if let Some(item) = entries.iter().find(|item| TransactionOutpoint::from(item.outpoint) == target) {
            let depth = virtual_daa_score.saturating_sub(item.utxo_entry.block_daa_score);
            last = Some(depth);
            if depth >= confirmations {
                return Ok(json!({
                    "outpoint": target.to_string(),
                    "address": String::from(&address),
                    "amount_kazmi": item.utxo_entry.amount,
                    "block_daa_score": item.utxo_entry.block_daa_score,
                    "virtual_daa_score": virtual_daa_score,
                    "confirmations_daa": depth,
                    "seconds": started.elapsed().as_secs_f64(),
                }));
            }
        }
        tokio::time::sleep(Duration::from_millis(200)).await;
    }
    Err(WalletError::Timeout(format!(
        "{target} not settled with {confirmations} DAA confirmations within {timeout}s (last depth {last:?})"
    )))
}

async fn run(cli: Cli) -> Result<serde_json::Value> {
    match cli.command {
        Command::Keygen { out } => {
            if out.exists() {
                return Err(WalletError::Usage(format!("{} exists; refusing to overwrite a key file", out.display())));
            }
            let (secret, public) = secp256k1::generate_keypair(&mut secp256k1::rand::thread_rng());
            let address = Address::new(Prefix::Simnet, Version::PubKey, &public.x_only_public_key().0.serialize());
            let body = json!({
                "warning": "DISPOSABLE KASCADE SIMNET TEST KEY. Plain text. Never use for value.",
                "network": "simnet",
                "private_key_hex": faster_hex::hex_string(&secret.secret_bytes()),
                "address": String::from(&address),
            });
            write_private(&out, &serde_json::to_string_pretty(&body).unwrap())?;
            Ok(json!({"address": String::from(&address), "key_file": out.display().to_string()}))
        }
        Command::Info { rpc } => {
            let client = connect(&rpc).await?;
            let rpc_err = |e: kaspa_rpc_core::RpcError| WalletError::Rpc(e.to_string());
            let server = client.get_server_info().await.map_err(rpc_err)?;
            let dag = client.get_block_dag_info().await.map_err(rpc_err)?;
            let peers = client.get_connected_peer_info().await.map_err(rpc_err)?.peer_info;
            Ok(json!({
                "network_id": server.network_id.to_string(),
                "server_version": server.server_version,
                "is_synced": server.is_synced,
                "has_utxo_index": server.has_utxo_index,
                "sink": dag.sink.to_string(),
                "virtual_daa_score": dag.virtual_daa_score,
                "block_count": dag.block_count,
                "header_count": dag.header_count,
                "tip_hashes": dag.tip_hashes.iter().map(|h| h.to_string()).collect::<Vec<_>>(),
                "pruning_point": dag.pruning_point_hash.to_string(),
                "difficulty": dag.difficulty,
                "past_median_time": dag.past_median_time,
                "peers": peers.iter().map(|p| json!({"address": p.address.to_string(), "outbound": p.is_outbound})).collect::<Vec<_>>(),
            }))
        }
        Command::Address { key } => Ok(json!({"address": String::from(&load_key(&key)?.1)})),
        Command::Balance { rpc, address, profile } => {
            let address = parse_simnet_address(&address)?;
            let maturity = coinbase_maturity(profile.as_deref())?;
            let client = connect(&rpc).await?;
            let f = funds(&client, &address, maturity).await?;
            let (m, i) = (total(&f.mature), total(&f.immature));
            Ok(json!({
                "address": String::from(&address),
                "virtual_daa_score": f.virtual_daa_score,
                "coinbase_maturity_daa": maturity,
                "mature_kazmi": m, "immature_kazmi": i, "total_kazmi": m + i,
                "mature": format_amount(m), "immature": format_amount(i), "total": format_amount(m + i),
                "mature_utxos": f.mature.len(), "immature_utxos": f.immature.len(),
            }))
        }
        Command::Send { rpc, key, to, amount, profile, dry_run } => send(&rpc, &key, &to, &amount, profile.as_deref(), dry_run).await,
        Command::Wait { rpc, txid, address, index, confirmations, timeout_secs } => {
            wait(&rpc, &txid, &address, index, confirmations, timeout_secs).await
        }
    }
}

#[cfg(unix)]
fn write_private(path: &Path, body: &str) -> Result<()> {
    use std::{io::Write, os::unix::fs::OpenOptionsExt};
    let mut file = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(path)
        .map_err(|e| WalletError::Usage(format!("cannot create {}: {e}", path.display())))?;
    file.write_all(body.as_bytes()).map_err(|e| WalletError::Usage(e.to_string()))
}

#[cfg(not(unix))]
fn write_private(path: &Path, body: &str) -> Result<()> {
    use std::io::Write;
    let mut file = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(path)
        .map_err(|e| WalletError::Usage(format!("cannot create {}: {e}", path.display())))?;
    file.write_all(body.as_bytes()).map_err(|e| WalletError::Usage(e.to_string()))
}

#[tokio::main]
async fn main() -> ExitCode {
    let cli = Cli::parse();
    match run(cli).await {
        Ok(value) => {
            println!("{}", serde_json::to_string_pretty(&value).unwrap());
            ExitCode::SUCCESS
        }
        Err(error) => {
            eprintln!("{}", json!({"error": error.kind(), "message": error.message()}));
            ExitCode::from(error.code())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn amounts_parse_exactly() {
        assert_eq!(parse_amount("1").unwrap(), SOMPI_PER_KASPA);
        assert_eq!(parse_amount("0.00000001").unwrap(), 1);
        assert_eq!(parse_amount("12.5").unwrap(), 1_250_000_000);
        for bad in ["", ".", "0", "0.0", "1.123456789", "-1", "1e3", "abc", "18446744073709551616"] {
            assert!(parse_amount(bad).is_err(), "{bad} should be refused");
        }
        assert_eq!(format_amount(1_250_000_001), "12.50000001");
    }

    #[test]
    fn only_simnet_p2pk_addresses_are_accepted() {
        let key = Keypair::from_seckey_slice(secp256k1::SECP256K1, &[7u8; 32]).unwrap();
        let xonly = key.x_only_public_key().0.serialize();
        let sim = String::from(&Address::new(Prefix::Simnet, Version::PubKey, &xonly));
        assert!(parse_simnet_address(&sim).is_ok());
        for prefix in [Prefix::Mainnet, Prefix::Testnet, Prefix::Devnet] {
            let other = String::from(&Address::new(prefix, Version::PubKey, &xonly));
            assert!(matches!(parse_simnet_address(&other), Err(WalletError::Usage(m)) if m.contains("wrong network")));
        }
        let mut corrupted = sim.clone();
        let last = corrupted.pop().unwrap();
        corrupted.push(if last == 'q' { 'p' } else { 'q' });
        assert!(matches!(parse_simnet_address(&corrupted), Err(WalletError::Usage(m)) if m.contains("invalid address")));
    }

    #[test]
    fn signed_spend_verifies_and_pays_relay_fee() {
        let key = Keypair::from_seckey_slice(secp256k1::SECP256K1, &[9u8; 32]).unwrap();
        let from = Address::new(Prefix::Simnet, Version::PubKey, &key.x_only_public_key().0.serialize());
        let to = Address::new(Prefix::Simnet, Version::PubKey, &[3u8; 32]);
        let entry = UtxoEntry::new(500 * SOMPI_PER_KASPA, pay_to_address_script(&from), 10, true, None);
        let input = (TransactionOutpoint::new(TransactionId::from_bytes([1u8; 32]), 0), entry);
        let signed = build_signed(key, std::slice::from_ref(&input), &[(100 * SOMPI_PER_KASPA, &to), (399 * SOMPI_PER_KASPA, &from)]);
        verify(&signed.as_verifiable()).unwrap();
        let (fee, fee_mass, storage) = fee_and_storage_mass(&signed).unwrap();
        assert!(fee >= fee_mass * MINIMUM_RELAY_FEE_PER_KG / 1000);
        assert!(fee_mass < MAXIMUM_STANDARD_MASS && storage < MAXIMUM_STANDARD_MASS);
        // A different key must not verify.
        let other = Keypair::from_seckey_slice(secp256k1::SECP256K1, &[8u8; 32]).unwrap();
        let forged = build_signed(other, &[input], &[(100 * SOMPI_PER_KASPA, &to)]);
        assert!(verify(&forged.as_verifiable()).is_err());
    }
}
