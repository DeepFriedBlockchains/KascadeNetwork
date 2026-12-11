use super::*;
use futures_util::{StreamExt, stream};
use kaspa_consensus_core::{config::params::BlockrateParams, mass::MassCalculator};
use std::collections::{HashMap, HashSet};
use std::{fs, io};
use tokio::time::{Instant, sleep_until};

const MATURITY: u64 = 2;
const BLOCK_INTERVAL: Duration = Duration::from_millis(200);
const WAVE_INTERVAL: Duration = Duration::from_millis(400);
const SAMPLE_INTERVAL: Duration = Duration::from_millis(50);
const PROCESS_SAMPLE_INTERVAL: Duration = Duration::from_millis(250);
const EARLY_WAKE_GUARD: Duration = Duration::from_millis(2);
const NODE_NAMES: [&str; 3] = ["miner", "submitter", "follower"];
/// Confirmations `utils::fetch_spendable_utxos` requires before a non-coinbase
/// output is offered as spendable.
const NON_COINBASE_CONFIRMATIONS: usize = 10;
/// Fan-out transactions submitted per funding round before blocks drain them.
const FUNDING_CHUNK: usize = 64;
/// Bound on paced blocks a single funding round may take to drain the mempool.
const FUNDING_DRAIN_BLOCKS: usize = 64;
/// Opt-in override of the P2P transaction relay batching interval (ms) for
/// throughput runs. Unset keeps the node default, so existing runs are unchanged.
const TX_RELAY_INTERVAL_ENV: &str = "KASCADE_SIMNET_TX_RELAY_INTERVAL_MS";
/// Opt-in override of concurrent RPC submissions in flight per wave, for
/// locating the submitter-side ceiling. Unset keeps each workload's value.
const IN_FLIGHT_ENV: &str = "KASCADE_SIMNET_THROUGHPUT_IN_FLIGHT";
/// Upper bound on the in-flight override, so a typo cannot open thousands of
/// concurrent submissions against a test node.
const MAX_IN_FLIGHT_OVERRIDE: usize = 1024;
/// Opt-in open-loop offer (`1`/`true`): waves start on a fixed schedule even when
/// earlier waves are still being admitted. Unset or `0`/`false` keeps the
/// closed-loop submitter used for all recorded closed-loop evidence.
const OPEN_LOOP_ENV: &str = "KASCADE_SIMNET_THROUGHPUT_OPEN_LOOP";
/// Opt-in override of the total spends offered, to lengthen the offer at the same
/// per-wave rate (duration = spends / spends_per_wave x 400 ms). The block bound
/// grows with it so the drain still fits. Unset keeps each workload's value.
const SPENDS_ENV: &str = "KASCADE_SIMNET_THROUGHPUT_SPENDS";
const MAX_SPENDS_OVERRIDE: usize = 200_000;

fn spends_override() -> Option<usize> {
    let value = std::env::var(SPENDS_ENV).ok()?;
    let spends = value.trim().parse::<usize>().unwrap_or_else(|_| panic!("{SPENDS_ENV} must be a positive integer, got `{value}`"));
    assert!((1..=MAX_SPENDS_OVERRIDE).contains(&spends), "{SPENDS_ENV}={spends} is outside 1..={MAX_SPENDS_OVERRIDE}");
    Some(spends)
}

fn open_loop_override() -> bool {
    match std::env::var(OPEN_LOOP_ENV) {
        Err(_) => false,
        Ok(value) => match value.trim() {
            "1" | "true" => true,
            "0" | "false" | "" => false,
            other => panic!("{OPEN_LOOP_ENV} must be 1/true or 0/false, got `{other}`"),
        },
    }
}

fn in_flight_override() -> Option<usize> {
    let value = std::env::var(IN_FLIGHT_ENV).ok()?;
    let in_flight =
        value.trim().parse::<usize>().unwrap_or_else(|_| panic!("{IN_FLIGHT_ENV} must be a positive integer, got `{value}`"));
    assert!((1..=MAX_IN_FLIGHT_OVERRIDE).contains(&in_flight), "{IN_FLIGHT_ENV}={in_flight} is outside 1..={MAX_IN_FLIGHT_OVERRIDE}");
    Some(in_flight)
}

fn tx_relay_interval_override() -> Option<u64> {
    let value = std::env::var(TX_RELAY_INTERVAL_ENV).ok()?;
    let ms = value.trim().parse::<u64>().unwrap_or_else(|_| panic!("{TX_RELAY_INTERVAL_ENV} must be milliseconds, got `{value}`"));
    assert!(
        (kaspad_lib::args::MIN_TX_RELAY_INTERVAL_MS..=kaspad_lib::args::MAX_TX_RELAY_INTERVAL_MS).contains(&ms),
        "{TX_RELAY_INTERVAL_ENV}={ms} is outside the accepted daemon range"
    );
    Some(ms)
}

struct Workload {
    blocks: usize,
    spends: usize,
    spends_per_wave: usize,
    observe_mempools: bool,
    measure_mass_and_disk: bool,
    early_wake_guard: bool,
    /// Concurrent RPC submissions in flight per wave; 1 keeps submission sequential.
    in_flight: usize,
    /// Signed spends funded per mature coinbase output. 1 spends coinbase outputs
    /// directly; larger values first split each coinbase into this many equal
    /// non-coinbase outputs so high spend counts need fewer funding blocks.
    fan_out: usize,
    /// P2P transaction relay batching interval for every node. `None` keeps the
    /// node default; the opt-in environment override still takes precedence.
    tx_relay_interval_ms: Option<u64>,
    /// Stop mining once every offered spend is included, with `blocks` as a bound.
    stop_when_drained: bool,
}

struct Spend {
    input: TransactionOutpoint,
    amount: u64,
    transaction: Transaction,
}

struct NativeBlockSample {
    hash: Hash,
    included: Vec<Hash>,
    started: Instant,
    accepted: Instant,
    deadline_lateness: Duration,
    active_wait: Duration,
}

struct SubmissionSample {
    started: Instant,
    accepted: Instant,
}

#[derive(Default)]
struct MempoolSamples {
    first_seen: HashMap<Hash, Instant>,
    peak: usize,
    samples: usize,
    depth: Vec<(Instant, usize)>,
}

async fn submit_spend(client: &GrpcClient, position: usize, spend: &Spend) -> (usize, SubmissionSample) {
    let id = spend.transaction.id();
    let started = Instant::now();
    let accepted = client
        .submit_transaction((&spend.transaction).into(), false)
        .await
        .unwrap_or_else(|error| panic!("submission {id} at wave position {position} rejected: {error}"));
    assert_eq!(accepted, id);
    (position, SubmissionSample { started, accepted: Instant::now() })
}

/// Closed loop: each wave starts after the previous wave's last admission and
/// at least `WAVE_INTERVAL` after the previous wave started, so slow admission
/// lowers the achieved offer below nominal.
async fn submit_waves(client: &GrpcClient, spends: &[Spend], spends_per_wave: usize, in_flight: usize) -> Vec<SubmissionSample> {
    let mut submissions = Vec::with_capacity(spends.len());
    let mut deadline = Instant::now();
    for wave in spends.chunks(spends_per_wave) {
        sleep_until(deadline).await;
        deadline = Instant::now() + WAVE_INTERVAL;
        let mut wave_samples = stream::iter(wave.iter().enumerate())
            .map(|(position, spend)| submit_spend(client, position, spend))
            .buffer_unordered(in_flight)
            .collect::<Vec<_>>()
            .await;
        // The evidence joins admission timestamps to the original spend order.
        wave_samples.sort_unstable_by_key(|(position, _)| *position);
        submissions.extend(wave_samples.into_iter().map(|(_, sample)| sample));
    }
    submissions
}

/// Open loop: wave `i` starts at `origin + i * WAVE_INTERVAL` whether or not
/// earlier waves finished, so the nominal rate is offered even when admission
/// lags. Each wave keeps at most `in_flight` submissions outstanding; total
/// concurrency is `in_flight` times the number of overlapping waves.
async fn submit_waves_open_loop(
    client: &GrpcClient,
    spends: &[Spend],
    spends_per_wave: usize,
    in_flight: usize,
) -> Vec<SubmissionSample> {
    let origin = Instant::now();
    let waves = spends.chunks(spends_per_wave).enumerate().map(|(index, wave)| async move {
        sleep_until(origin + WAVE_INTERVAL * u32::try_from(index).unwrap()).await;
        let mut wave_samples = stream::iter(wave.iter().enumerate())
            .map(|(position, spend)| submit_spend(client, position, spend))
            .buffer_unordered(in_flight)
            .collect::<Vec<_>>()
            .await;
        wave_samples.sort_unstable_by_key(|(position, _)| *position);
        wave_samples
    });
    // join_all returns waves in input order, so samples stay in spend order.
    futures_util::future::join_all(waves).await.into_iter().flatten().map(|(_, sample)| sample).collect()
}

async fn mine_workload(
    client: &GrpcClient,
    miner: &Address,
    spends_by_id: &HashMap<Hash, &Spend>,
    block_count: usize,
    early_wake_guard: bool,
    stop_when_drained: bool,
) -> Vec<NativeBlockSample> {
    let mut native_blocks = Vec::with_capacity(block_count);
    let mut included_spends = 0;
    let mut deadline = Instant::now();
    for _ in 0..block_count {
        let wake = if early_wake_guard { deadline - EARLY_WAKE_GUARD } else { deadline };
        sleep_until(wake).await;
        let woke_at = Instant::now();
        let mut started = woke_at;
        while started < deadline {
            std::hint::spin_loop();
            started = Instant::now();
        }
        let deadline_lateness = started - deadline;
        let active_wait = started - woke_at;
        assert!(started >= deadline);
        if let Some(previous) = native_blocks.last() {
            let previous: &NativeBlockSample = previous;
            assert!(started.duration_since(previous.started) >= BLOCK_INTERVAL);
        }
        deadline = started + BLOCK_INTERVAL;
        let template = client.get_block_template(miner.clone(), vec![]).await.unwrap().block;
        let included = template.transactions[1..]
            .iter()
            .cloned()
            .map(|transaction| {
                let tx = Transaction::try_from(transaction).unwrap();
                let submitted = &spends_by_id.get(&tx.id()).expect("template contained an unexpected spend").transaction;
                assert_eq!(tx.inputs[0].signature_script, submitted.inputs[0].signature_script);
                tx.id()
            })
            .collect::<Vec<_>>();
        let hash = submit_native_template(client, template).await;
        included_spends += included.len();
        native_blocks.push(NativeBlockSample { hash, included, started, accepted: Instant::now(), deadline_lateness, active_wait });
        if stop_when_drained && included_spends == spends_by_id.len() {
            break;
        }
    }
    native_blocks
}

async fn observe_mempools(nodes: [&GrpcClient; 3], samples: &mut [MempoolSamples; 3]) {
    loop {
        let entries = tokio::join!(
            nodes[0].get_mempool_entries(false, false),
            nodes[1].get_mempool_entries(false, false),
            nodes[2].get_mempool_entries(false, false),
        );
        let observed = Instant::now();
        for (sample, entries) in samples.iter_mut().zip([entries.0, entries.1, entries.2]) {
            let entries = entries.unwrap();
            sample.peak = sample.peak.max(entries.len());
            sample.samples += 1;
            sample.depth.push((observed, entries.len()));
            for entry in entries {
                let transaction = Transaction::try_from(entry.transaction).unwrap();
                sample.first_seen.entry(transaction.id()).or_insert(observed);
            }
        }
        tokio::time::sleep(SAMPLE_INTERVAL).await;
    }
}

fn latency_us(mut samples: Vec<u128>) -> Option<[u128; 3]> {
    if samples.is_empty() {
        return None;
    }
    samples.sort_unstable();
    let rank = |percent: usize| samples[(samples.len() * percent).div_ceil(100) - 1];
    Some([rank(50), rank(95), rank(100)])
}

fn latency_tail_us(mut samples: Vec<u128>) -> Option<[u128; 4]> {
    if samples.is_empty() {
        return None;
    }
    samples.sort_unstable();
    let rank = |percent: usize| samples[(samples.len() * percent).div_ceil(100) - 1];
    Some([rank(50), rank(95), rank(99), rank(100)])
}

fn utilization_summary(mut samples: Vec<f64>) -> Option<[f64; 4]> {
    if samples.is_empty() {
        return None;
    }
    let mean = samples.iter().sum::<f64>() / samples.len() as f64;
    samples.sort_unstable_by(f64::total_cmp);
    let rank = |percent: usize| samples[(samples.len() * percent).div_ceil(100) - 1];
    Some([mean, rank(50), rank(95), rank(100)])
}

fn signed_native_transaction(
    input: TransactionOutpoint,
    entry: UtxoEntry,
    outputs: Vec<TransactionOutput>,
    key: secp256k1::Keypair,
) -> Transaction {
    let tx = Transaction::new(
        TX_VERSION_TOCCATA,
        vec![TransactionInput::new_with_compute_budget(input, vec![], 0, 0)],
        outputs,
        0,
        SUBNETWORK_ID_NATIVE,
        0,
        vec![],
    );
    let mut signed = sign(MutableTransaction::with_entries(tx, vec![entry]), key).tx;
    signed.finalize();
    signed
}

async fn submit_paced_native_block(client: &GrpcClient, miner: &Address) -> Hash {
    let start = Instant::now();
    let hash = submit_native_block(client, miner, false).await;
    sleep_until(start + BLOCK_INTERVAL).await;
    hash
}

/// Splits mature coinbase outputs into equal non-coinbase outputs paying the
/// miner key, mines them on the leader and returns the funding transaction ids.
/// Runs before the measured window, so it never touches the measured blocks.
async fn fan_out_funding(
    client: &GrpcClient,
    miner: &Address,
    key: secp256k1::Keypair,
    coinbases: usize,
    fan_out: usize,
    anchor: &mut Hash,
) -> HashSet<Hash> {
    let fee_amount = fee::calc_for_plain_standard_tx(1, fan_out as u64);
    let funding = utils::fetch_spendable_utxos(client, miner.clone(), MATURITY)
        .await
        .into_iter()
        .filter(|(_, entry)| entry.is_coinbase)
        .take(coinbases)
        .map(|(input, entry)| {
            let share = entry.amount.checked_sub(fee_amount).unwrap() / fan_out as u64;
            assert!(share > fee::calc_for_plain_standard_tx(1, 1), "fan-out share must fund a signed spend");
            let outputs = vec![TransactionOutput::new(share, pay_to_address_script(miner)); fan_out];
            signed_native_transaction(input, entry, outputs, key)
        })
        .collect::<Vec<_>>();
    assert_eq!(funding.len(), coinbases, "not enough mature coinbase outputs to fan out");
    for chunk in funding.chunks(FUNDING_CHUNK) {
        for tx in chunk {
            let id = tx.id();
            let accepted = client
                .submit_transaction(tx.into(), false)
                .await
                .unwrap_or_else(|error| panic!("fan-out funding {id} rejected: {error}"));
            assert_eq!(accepted, id);
        }
        let mut drained = false;
        for _ in 0..FUNDING_DRAIN_BLOCKS {
            *anchor = submit_paced_native_block(client, miner).await;
            if client.get_mempool_entries(false, false).await.unwrap().is_empty() {
                drained = true;
                break;
            }
        }
        assert!(drained, "fan-out funding round did not drain within {FUNDING_DRAIN_BLOCKS} blocks");
    }
    for _ in 0..NON_COINBASE_CONFIRMATIONS + 2 {
        *anchor = submit_paced_native_block(client, miner).await;
    }
    funding.iter().map(|tx| tx.id()).collect()
}

/// Whole-process CPU and memory samples taken during the measured window. All
/// three daemons and the load driver share this process, so the figures are the
/// combined cost of a three-node single-host Simnet plus its submitter.
#[derive(Default)]
struct ProcessSamples {
    clock_ticks_per_second: u64,
    /// (sample time, cumulative user+system CPU ticks, resident set kB)
    samples: Vec<(Instant, u64, u64)>,
}

/// Cumulative user+system CPU ticks and current RSS (kB) of this process, from
/// Linux procfs. `None` where procfs is unavailable.
fn read_process_usage() -> Option<(u64, u64)> {
    let stat = fs::read_to_string("/proc/self/stat").ok()?;
    // Fields after the parenthesised command name; utime and stime are fields 14
    // and 15 of the full line, so 12 and 13 after the name.
    let after_name = &stat[stat.rfind(')')? + 2..];
    let fields = after_name.split_whitespace().collect::<Vec<_>>();
    let ticks = fields.get(11)?.parse::<u64>().ok()? + fields.get(12)?.parse::<u64>().ok()?;
    let status = fs::read_to_string("/proc/self/status").ok()?;
    let rss_kb = status.lines().find_map(|line| line.strip_prefix("VmRSS:"))?.split_whitespace().next()?.parse::<u64>().ok()?;
    Some((ticks, rss_kb))
}

fn clock_ticks_per_second() -> u64 {
    std::process::Command::new("getconf")
        .arg("CLK_TCK")
        .output()
        .ok()
        .and_then(|output| String::from_utf8(output.stdout).ok())
        .and_then(|text| text.trim().parse::<u64>().ok())
        .filter(|ticks| *ticks > 0)
        .unwrap_or(100)
}

async fn sample_process(samples: &mut ProcessSamples) {
    samples.clock_ticks_per_second = clock_ticks_per_second();
    loop {
        if let Some((ticks, rss_kb)) = read_process_usage() {
            samples.samples.push((Instant::now(), ticks, rss_kb));
        }
        tokio::time::sleep(PROCESS_SAMPLE_INTERVAL).await;
    }
}

fn report_process_samples(samples: &ProcessSamples, start: Instant) {
    let host_cpus = std::thread::available_parallelism().map_or(0, |cpus| cpus.get());
    let (Some(first), Some(last)) = (samples.samples.first(), samples.samples.last()) else {
        println!("phase6_native_signed_throughput_process available=false host_cpus={host_cpus}");
        return;
    };
    let ticks = samples.clock_ticks_per_second as f64;
    let wall = last.0.duration_since(first.0).as_secs_f64();
    let mean_cores = if wall > 0.0 { (last.1 - first.1) as f64 / ticks / wall } else { 0.0 };
    let mut interval_cores = samples
        .samples
        .windows(2)
        .map(|pair| {
            let dt = pair[1].0.duration_since(pair[0].0).as_secs_f64();
            if dt > 0.0 { (pair[1].1 - pair[0].1) as f64 / ticks / dt } else { 0.0 }
        })
        .collect::<Vec<_>>();
    interval_cores.sort_unstable_by(f64::total_cmp);
    let pick = |q: f64| interval_cores.get(((interval_cores.len() as f64 - 1.0) * q).round() as usize).copied().unwrap_or(0.0);
    let peak_rss_kb = samples.samples.iter().map(|(_, _, rss)| *rss).max().unwrap_or(0);
    println!(
        "phase6_native_signed_throughput_process available=true host_cpus={host_cpus} clock_ticks={} samples={} sampled_us={} cpu_cores_mean={mean_cores:.3} cpu_cores_p50_p95_max=[{:.3}, {:.3}, {:.3}] rss_kb_start={} rss_kb_end={} rss_kb_peak={peak_rss_kb} first_sample_offset_us={}",
        samples.clock_ticks_per_second,
        samples.samples.len(),
        (wall * 1e6) as u64,
        pick(0.5),
        pick(0.95),
        pick(1.0),
        first.2,
        last.2,
        first.0.saturating_duration_since(start).as_micros(),
    );
}

async fn sample_resources(nodes: [&GrpcClient; 3], stage: &str) {
    for (name, client) in NODE_NAMES.into_iter().zip(nodes) {
        let metrics = client.get_metrics(true, false, true, false, true, false).await.unwrap();
        let process = metrics.process_metrics.unwrap();
        let p2p = metrics.bandwidth_metrics.unwrap();
        let storage = metrics.storage_metrics.unwrap();
        let mempool = client.get_mempool_entries(false, false).await.unwrap().len();
        println!(
            "phase6_native_signed_throughput_metrics stage={stage} node={name} p2p_tx={} p2p_rx={} storage_bytes={} mempool_entries={mempool} shared_process_rss_bytes={} shared_process_cpu={}",
            p2p.p2p_bytes_tx, p2p.p2p_bytes_rx, storage.storage_size_bytes, process.resident_set_size, process.cpu_usage
        );
    }
}

fn logical_data_bytes(root: &Path) -> io::Result<u64> {
    let mut bytes = 0_u64;
    for entry in fs::read_dir(root)? {
        let entry = entry?;
        let metadata = match fs::symlink_metadata(entry.path()) {
            Ok(metadata) => metadata,
            // RocksDB and logging may remove temporary files while a node is running.
            Err(error) if error.kind() == io::ErrorKind::NotFound => continue,
            Err(error) => return Err(error),
        };
        if metadata.is_dir() {
            match logical_data_bytes(&entry.path()) {
                Ok(size) => bytes += size,
                Err(error) if error.kind() == io::ErrorKind::NotFound => continue,
                Err(error) => return Err(error),
            }
        } else if metadata.is_file() {
            bytes += metadata.len();
        }
    }
    Ok(bytes)
}

fn report_disk_usage(nodes: [&Daemon; 3], stage: &str) {
    for (name, daemon) in NODE_NAMES.into_iter().zip(nodes) {
        let args = daemon.args.read();
        let appdir = Path::new(args.appdir.as_deref().expect("fixture data directory"));
        let logical_bytes = logical_data_bytes(appdir).expect("sample fixture data directory");
        assert!(logical_bytes > 0);
        println!("phase6_native_signed_throughput_disk stage={stage} node={name} logical_bytes={logical_bytes}");
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "dedicated native signed workload and evidence gate"]
async fn phase6_measures_pipelined_native_signed_settlement_throughput() {
    run_workload(Workload {
        blocks: 40,
        spends: 40,
        spends_per_wave: 4,
        observe_mempools: false,
        measure_mass_and_disk: false,
        early_wake_guard: false,
        in_flight: 1,
        fan_out: 1,
        tx_relay_interval_ms: None,
        stop_when_drained: false,
    })
    .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "dedicated progressive native signed workload and evidence gate"]
async fn phase6_measures_progressive_native_signed_settlement_throughput() {
    let early_wake_guard = std::env::var_os("KASCADE_SIMNET_TEST_EARLY_WAKE").is_some();
    run_workload(Workload {
        blocks: 80,
        spends: 192,
        spends_per_wave: 16,
        observe_mempools: true,
        measure_mass_and_disk: false,
        early_wake_guard,
        in_flight: 1,
        fan_out: 1,
        tx_relay_interval_ms: None,
        stop_when_drained: false,
    })
    .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "dedicated higher-rate native signed workload and evidence gate"]
async fn phase6_measures_500_native_signed_spends_at_100_offered_tps() {
    // Forty spends per 400 ms wave are a nominal 100 TPS offer. The observed
    // submission, admission, inclusion and fee settlement rates are separate.
    run_workload(Workload {
        blocks: 100,
        spends: 500,
        spends_per_wave: 40,
        observe_mempools: true,
        measure_mass_and_disk: true,
        early_wake_guard: false,
        in_flight: 1,
        fan_out: 1,
        tx_relay_interval_ms: None,
        stop_when_drained: false,
    })
    .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "dedicated 1,000 TPS offered native signed saturation workload"]
async fn phase6_measures_10000_native_signed_spends_at_1000_offered_tps() {
    // 400 spends per 400 ms wave are a nominal 1,000 TPS offer for 10 s. Mining
    // stops once every spend is included, bounded by 250 blocks (~50 s at 5 BPS).
    // Throughput is measured, never gated: only settlement correctness is asserted.
    run_workload(Workload {
        blocks: 250,
        spends: 10_000,
        spends_per_wave: 400,
        observe_mempools: true,
        measure_mass_and_disk: true,
        early_wake_guard: false,
        in_flight: 32,
        fan_out: 8,
        tx_relay_interval_ms: Some(100),
        stop_when_drained: true,
    })
    .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "dedicated 1,500 TPS offered native signed saturation workload"]
async fn phase6_measures_15000_native_signed_spends_at_1500_offered_tps() {
    // 600 spends per 400 ms wave are a nominal 1,500 TPS offer for 10 s, at the
    // ~1,520 TPS compute-mass ceiling of this transaction shape at 5 BPS. Mining
    // stops once every spend is included, bounded by 300 blocks (~60 s at 5 BPS).
    // Throughput is measured, never gated: only settlement correctness is asserted.
    run_workload(Workload {
        blocks: 300,
        spends: 15_000,
        spends_per_wave: 600,
        observe_mempools: true,
        measure_mass_and_disk: true,
        early_wake_guard: false,
        in_flight: 32,
        fan_out: 8,
        tx_relay_interval_ms: Some(100),
        stop_when_drained: true,
    })
    .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "dedicated 1,750 TPS offered native signed overload workload"]
async fn phase6_measures_17500_native_signed_spends_at_1750_offered_tps() {
    // 700 spends per 400 ms wave are a nominal 1,750 TPS offer for 10 s, above the
    // ~1,520 TPS compute-mass ceiling of this transaction shape at 5 BPS, so a
    // backlog is expected to build and then drain. Mass limits are unchanged.
    // Mining stops once every spend is included, bounded by 350 blocks (~70 s).
    // Throughput is measured, never gated: only settlement correctness is asserted.
    run_workload(Workload {
        blocks: 350,
        spends: 17_500,
        spends_per_wave: 700,
        observe_mempools: true,
        measure_mass_and_disk: true,
        early_wake_guard: false,
        in_flight: 32,
        fan_out: 8,
        tx_relay_interval_ms: Some(100),
        stop_when_drained: true,
    })
    .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "dedicated 2,000 TPS offered native signed overload workload"]
async fn phase6_measures_20000_native_signed_spends_at_2000_offered_tps() {
    // 800 spends per 400 ms wave are a nominal 2,000 TPS offer for 10 s, about 30%
    // above the ~1,520 TPS compute-mass ceiling. Mass limits are unchanged. Mining
    // stops once every spend is included, bounded by 400 blocks (~80 s).
    // Throughput is measured, never gated: only settlement correctness is asserted.
    run_workload(Workload {
        blocks: 400,
        spends: 20_000,
        spends_per_wave: 800,
        observe_mempools: true,
        measure_mass_and_disk: true,
        early_wake_guard: false,
        in_flight: 32,
        fan_out: 8,
        tx_relay_interval_ms: Some(100),
        stop_when_drained: true,
    })
    .await;
}

async fn run_workload(mut workload: Workload) {
    if let Some(in_flight) = in_flight_override() {
        workload.in_flight = in_flight;
    }
    let open_loop = open_loop_override();
    if let Some(spends) = spends_override() {
        // Keep the original blocks-per-spend headroom so the drain bound scales.
        workload.blocks = workload.blocks.max((workload.blocks * spends).div_ceil(workload.spends));
        workload.spends = spends;
    }
    kaspa_alloc::init_allocator_with_default_settings();
    let temp = tempfile::tempdir().unwrap();
    let params = temp.path().join("native-signed-throughput.json");
    let mut blockrate = BlockrateParams::new::<5>();
    blockrate.coinbase_maturity = MATURITY;
    std::fs::write(
        &params,
        serde_json::json!({"skip_proof_of_work": false, "shielded_coinbase": false, "blockrate": blockrate}).to_string(),
    )
    .unwrap();
    let tx_relay_interval_ms = tx_relay_interval_override().or(workload.tx_relay_interval_ms);
    println!(
        "phase6_native_signed_throughput_config tx_relay_interval_ms={}",
        tx_relay_interval_ms.map_or_else(|| "default".to_string(), |ms| ms.to_string())
    );
    let args = Args { utxoindex: true, tx_relay_interval_ms, ..native_simnet_args(&params) };
    let mut leader = loopback_daemon(args.clone());
    let mut submitter = loopback_daemon(args.clone());
    let mut follower = loopback_daemon(args);
    let leader_rpc = leader.start().await;
    let submitter_rpc = submitter.start().await;
    let follower_rpc = follower.start().await;
    let nodes = [&leader_rpc, &submitter_rpc, &follower_rpc];
    connect(&leader, &submitter_rpc).await;
    connect(&leader, &follower_rpc).await;
    wait_for_peer_count(&leader_rpc, 2).await;
    for node in [&submitter_rpc, &follower_rpc] {
        wait_for_peer_count(node, 1).await;
    }

    let key = secp256k1::Keypair::from_seckey_slice(secp256k1::SECP256K1, &[9; 32]).unwrap();
    let receiver = secp256k1::Keypair::from_seckey_slice(secp256k1::SECP256K1, &[12; 32]).unwrap();
    let miner = Address::new(leader.network.into(), Version::PubKey, &key.x_only_public_key().0.serialize());
    let destination = Address::new(leader.network.into(), Version::PubKey, &receiver.x_only_public_key().0.serialize());
    for node in nodes {
        wait_for_sink(node, SIMNET_GENESIS.hash).await;
    }
    assert!(workload.fan_out >= 1 && workload.in_flight >= 1);
    let funding_coinbases = workload.spends.div_ceil(workload.fan_out);
    let mut anchor = SIMNET_GENESIS.hash;
    for height in 0..funding_coinbases + MATURITY as usize + 3 {
        let start = Instant::now();
        anchor = submit_native_block(&leader_rpc, &miner, height == 0).await;
        sleep_until(start + BLOCK_INTERVAL).await;
    }
    let funding_ids = if workload.fan_out > 1 {
        Some(fan_out_funding(&leader_rpc, &miner, key, funding_coinbases, workload.fan_out, &mut anchor).await)
    } else {
        None
    };
    for node in nodes {
        wait_for_sink(node, anchor).await;
        assert!(node.get_server_info().await.unwrap().is_synced);
        assert!(node.get_mempool_entries(false, false).await.unwrap().is_empty(), "funding must leave every mempool empty");
    }
    let fee_amount = fee::calc_for_plain_standard_tx(1, 1);
    let spends = utils::fetch_spendable_utxos(&submitter_rpc, miner.clone(), MATURITY)
        .await
        .into_iter()
        .filter(|(input, entry)| match &funding_ids {
            Some(ids) => !entry.is_coinbase && ids.contains(&input.transaction_id),
            None => entry.is_coinbase,
        })
        .take(workload.spends)
        .map(|(input, entry)| {
            let amount = entry.amount.checked_sub(fee_amount).unwrap();
            let transaction = if entry.is_coinbase {
                signed_spend(input, entry, &destination, key, fee_amount)
            } else {
                let output = TransactionOutput::new(amount, pay_to_address_script(&destination));
                signed_native_transaction(input, entry, vec![output], key)
            };
            Spend { input, amount, transaction }
        })
        .collect::<Vec<_>>();
    let spends_by_id = spends.iter().map(|spend| (spend.transaction.id(), spend)).collect::<HashMap<_, _>>();
    assert_eq!(spends_by_id.len(), workload.spends);
    println!(
        "phase6_native_signed_throughput_offer offer_mode={} spends={} spends_per_wave={} wave_interval_us={} nominal_offered_tps={:.3} in_flight={} fan_out={} funding_coinbases={} block_bound={} stop_when_drained={}",
        if open_loop { "open_loop" } else { "closed_loop" },
        workload.spends,
        workload.spends_per_wave,
        WAVE_INTERVAL.as_micros(),
        workload.spends_per_wave as f64 / WAVE_INTERVAL.as_secs_f64(),
        workload.in_flight,
        workload.fan_out,
        funding_coinbases,
        workload.blocks,
        workload.stop_when_drained,
    );
    sample_resources(nodes, "before").await;
    if workload.measure_mass_and_disk {
        report_disk_usage([&leader, &submitter, &follower], "before");
    }

    // Mining never waits for a wave to propagate. This is a real queued
    // workload; the existing idle-inventory qualification remains distinct.
    let start = Instant::now();
    let mut process = ProcessSamples::default();
    let paced_work = async {
        tokio::select! {
            result = async {
                tokio::join!(
                    async {
                        if open_loop {
                            submit_waves_open_loop(&submitter_rpc, &spends, workload.spends_per_wave, workload.in_flight).await
                        } else {
                            submit_waves(&submitter_rpc, &spends, workload.spends_per_wave, workload.in_flight).await
                        }
                    },
                    mine_workload(&leader_rpc, &miner, &spends_by_id, workload.blocks, workload.early_wake_guard, workload.stop_when_drained)
                )
            } => result,
            _ = sample_process(&mut process) => unreachable!(),
        }
    };
    let mut mempools: [MempoolSamples; 3] = std::array::from_fn(|_| MempoolSamples::default());
    let (submissions, native) = if workload.observe_mempools {
        tokio::select! {
            result = paced_work => result,
            _ = observe_mempools(nodes, &mut mempools) => unreachable!(),
        }
    } else {
        paced_work.await
    };
    assert_eq!(submissions.len(), workload.spends);
    if workload.stop_when_drained {
        assert!(!native.is_empty() && native.len() <= workload.blocks);
    } else {
        assert_eq!(native.len(), workload.blocks);
    }
    assert!(native.windows(2).all(|pair| pair[1].started.duration_since(pair[0].started) >= BLOCK_INTERVAL));

    report_process_samples(&process, start);

    for (block, sample) in native.iter().enumerate() {
        println!(
            "phase6_native_signed_throughput_block block={block} hash={} included={} deadline_lateness_us={} active_wait_us={}",
            sample.hash,
            sample.included.len(),
            sample.deadline_lateness.as_micros(),
            sample.active_wait.as_micros()
        );
    }
    if workload.observe_mempools {
        for (name, sample) in NODE_NAMES.into_iter().zip(mempools) {
            assert!(sample.samples > 0);
            let final_depth = sample.depth.last().map_or(0, |(_, depth)| *depth);
            println!(
                "phase6_native_signed_throughput_backlog_summary node={name} samples={} peak={} final={final_depth}",
                sample.samples, sample.peak
            );
            for (observed, depth) in &sample.depth {
                let elapsed_us = observed.duration_since(start).as_micros();
                println!("phase6_native_signed_throughput_backlog node={name} elapsed_us={elapsed_us} depth={depth}");
            }
            let propagation = spends
                .iter()
                .zip(&submissions)
                .filter_map(|(spend, submission)| {
                    sample.first_seen.get(&spend.transaction.id()).map(|seen| seen.duration_since(submission.started).as_micros())
                })
                .collect::<Vec<_>>();
            println!(
                "phase6_native_signed_throughput_mempool node={name} samples={} sampled_peak={} observed_spends={} propagation_us_p50_p95_max={:?}",
                sample.samples,
                sample.peak,
                propagation.len(),
                latency_us(propagation),
            );
        }
    }

    // The child that settles the final measured block must also respect the
    // minimum mining-start interval, even though it is outside the BPS window.
    let closing_deadline = native.last().unwrap().started + BLOCK_INTERVAL;
    sleep_until(closing_deadline).await;
    assert!(Instant::now() >= closing_deadline);
    let tip = submit_native_block(&leader_rpc, &miner, false).await;
    let fanout_started = Instant::now();
    // Use the accepted next block as the fee-settlement observation, then
    // verify below that each next block actually carries its parent's fees.
    let next_acceptances = native.iter().skip(1).map(|block| block.accepted).chain([fanout_started]);
    let mut included_and_settled = HashMap::with_capacity(workload.spends);
    for (block, settled) in native.iter().zip(next_acceptances) {
        for id in &block.included {
            assert!(included_and_settled.insert(*id, (block.accepted, settled)).is_none(), "fixture spend included twice");
        }
    }
    println!(
        "phase6_native_signed_throughput_accounting offered={} included={} unsettled={} blocks={} block_bound={}",
        workload.spends,
        included_and_settled.len(),
        workload.spends - included_and_settled.len(),
        native.len(),
        workload.blocks
    );
    assert_eq!(included_and_settled.len(), workload.spends, "all offered spends must settle within the bounded native block workload");
    assert!(native.iter().filter(|block| !block.included.is_empty()).count() >= 3, "workload must settle across distinct blocks");
    for node in nodes {
        wait_for_sink(node, tip).await;
    }
    let observed_convergence = fanout_started.elapsed();
    sample_resources(nodes, "converged").await;
    let selected = native.iter().map(|sample| sample.hash).chain([tip]).collect::<Vec<_>>();
    let reference = leader_rpc.get_block_dag_info().await.unwrap();
    let params = &SIMNET_PARAMS;
    let coinbase = CoinbaseManager::new(
        params.coinbase_payload_script_public_key_max_len,
        params.max_coinbase_payload_len,
        params.deflationary_phase_daa_score,
        params.pre_deflationary_phase_base_subsidy,
        params.bps_history(),
        params.toccata_activation,
        params.dev_fee_permille,
        params.dev_fee_recipient,
        params.dev_fee_accrual_activation,
        params.dev_fee_payout_interval,
    );
    for node in nodes {
        let dag = node.get_block_dag_info().await.unwrap();
        assert_eq!(dag.virtual_daa_score, reference.virtual_daa_score);
        assert_eq!(dag.pruning_point_hash, reference.pruning_point_hash);
        let history = node.get_virtual_chain_from_block(anchor, false, None).await.unwrap();
        assert!(history.removed_chain_block_hashes.is_empty());
        assert_eq!(history.added_chain_block_hashes, selected);
        let utxos = node.get_utxos_by_addresses(vec![miner.clone(), destination.clone()]).await.unwrap();
        let utxos_by_outpoint =
            utxos.iter().map(|entry| (TransactionOutpoint::from(entry.outpoint), entry)).collect::<HashMap<_, _>>();
        assert_eq!(utxos_by_outpoint.len(), utxos.len(), "UTXO response contains duplicate outpoints");
        for spend in &spends {
            let output = TransactionOutpoint::new(spend.transaction.id(), 0);
            let entry = utxos_by_outpoint.get(&output).expect("spend must settle on all three nodes");
            assert_eq!(entry.address.as_ref(), Some(&destination));
            assert_eq!(entry.utxo_entry.amount, spend.amount);
            assert!(!entry.utxo_entry.is_coinbase);
            assert!(!utxos_by_outpoint.contains_key(&spend.input));
        }
        assert!(node.get_mempool_entries(false, false).await.unwrap().is_empty());
    }
    let mass_calculator = MassCalculator::new_with_consensus_params(params);
    let mass_limits = params.block_mass_limits();
    let mut compute_utilization = Vec::with_capacity(native.len());
    for (block, (source, &child_hash)) in native.iter().zip(&selected[1..]).enumerate() {
        let parent = leader_rpc.get_block(source.hash, true).await.unwrap();
        let child = leader_rpc.get_block(child_hash, true).await.unwrap();
        let subsidy = coinbase.deserialize_coinbase_payload(&parent.transactions[0].payload).unwrap().subsidy;
        assert!(subsidy > 0);
        let fees = u64::try_from(source.included.len()).unwrap() * fee_amount;
        assert_eq!(child.transactions[0].outputs.iter().map(|output| output.value).sum::<u64>(), subsidy + fees);
        if workload.measure_mass_and_disk {
            // Mirror the consensus body mass dimensions, using the accepted
            // storage commitments that were checked against the UTXO context.
            let mut compute = 0;
            let mut transient = 0;
            let mut storage = 0;
            for tx in parent.transactions.into_iter().map(|tx| Transaction::try_from(tx).unwrap()) {
                let mass = mass_calculator.calc_non_contextual_masses(&tx);
                compute += mass.compute_mass;
                transient += mass.transient_mass;
                storage += tx.storage_mass();
            }
            let limits = mass_limits.get(parent.header.daa_score);
            assert!(compute <= limits.compute && transient <= limits.transient && storage <= limits.storage);
            compute_utilization.push(compute as f64 / limits.compute as f64);
            println!(
                "phase6_native_signed_throughput_mass block={block} hash={} compute={compute} compute_limit={} transient={transient} transient_limit={} storage={storage} storage_limit={}",
                source.hash, limits.compute, limits.transient, limits.storage,
            );
        }
    }
    let last_inclusion = included_and_settled.values().map(|(included, _)| *included).max().unwrap().duration_since(start);
    let last_settlement = included_and_settled.values().map(|(_, settled)| *settled).max().unwrap().duration_since(start);
    for (spend, submission) in spends.iter().zip(&submissions) {
        let (included, settled) = included_and_settled[&spend.transaction.id()];
        println!(
            "phase6_native_signed_throughput_spend id={} attempt_us={} accepted_us={} included_us={} fee_settled_us={}",
            spend.transaction.id(),
            submission.started.duration_since(start).as_micros(),
            submission.accepted.duration_since(start).as_micros(),
            included.duration_since(start).as_micros(),
            settled.duration_since(start).as_micros(),
        );
    }
    let span = native.last().unwrap().accepted.duration_since(native[0].accepted);
    let last_attempt = submissions.iter().map(|sample| sample.started).max().unwrap();
    let last_admission = submissions.iter().map(|sample| sample.accepted).max().unwrap();
    let settlement = latency_us(
        spends
            .iter()
            .zip(&submissions)
            .map(|(spend, submission)| included_and_settled[&spend.transaction.id()].1.duration_since(submission.started).as_micros())
            .collect(),
    );
    println!(
        "phase6_native_signed_throughput_summary blocks={} submitted={} accepted={} settled={} rejected=0 fees={} measured_bps={:.6} measured_submitted_tps={:.6} measured_accepted_tps={:.6} measured_inclusion_tps={:.6} measured_fee_settlement_tps={:.6} workload_start_to_last_inclusion_us={} workload_start_to_last_fee_settlement_us={} fee_settlement_us_p50_p95_max={settlement:?} all_tip_observation_us={} tip={tip}",
        native.len(),
        submissions.len(),
        submissions.len(),
        included_and_settled.len(),
        workload.spends as u64 * fee_amount,
        (native.len() - 1) as f64 / span.as_secs_f64(),
        submissions.len() as f64 / last_attempt.duration_since(start).as_secs_f64(),
        submissions.len() as f64 / last_admission.duration_since(start).as_secs_f64(),
        included_and_settled.len() as f64 / last_inclusion.as_secs_f64(),
        included_and_settled.len() as f64 / last_settlement.as_secs_f64(),
        last_inclusion.as_micros(),
        last_settlement.as_micros(),
        observed_convergence.as_micros()
    );
    // In-window view: blocks mined from the first submission attempt up to and
    // including the block that carried the last inclusion. Trailing blocks
    // mined after the last inclusion are excluded from every window metric.
    let first_attempt = submissions.iter().map(|sample| sample.started).min().unwrap();
    let window_end = native.iter().rposition(|block| !block.included.is_empty()).unwrap();
    let window = &native[..=window_end];
    let window_empty = window.iter().filter(|block| block.included.is_empty()).count();
    let window_span = window[window_end].accepted.duration_since(first_attempt);
    let window_utilization = compute_utilization.iter().take(window.len()).copied().collect::<Vec<_>>();
    let window_full = window_utilization.iter().filter(|utilization| **utilization >= 0.99).count();
    let since_attempt = |at: Instant| at.duration_since(first_attempt).as_secs_f64();
    let admission_latency =
        latency_tail_us(submissions.iter().map(|sample| sample.accepted.duration_since(sample.started).as_micros()).collect());
    let inclusion_latency = latency_tail_us(
        spends
            .iter()
            .zip(&submissions)
            .map(|(spend, submission)| included_and_settled[&spend.transaction.id()].0.duration_since(submission.started).as_micros())
            .collect(),
    );
    let fee_settlement_latency = latency_tail_us(
        spends
            .iter()
            .zip(&submissions)
            .map(|(spend, submission)| included_and_settled[&spend.transaction.id()].1.duration_since(submission.started).as_micros())
            .collect(),
    );
    println!(
        "phase6_native_signed_throughput_window window_blocks={} empty_blocks={window_empty} full_blocks_ge_99pct={window_full} window_us={} window_bps={:.6} nominal_offered_tps={:.3} offered_tps={:.6} admission_tps={:.6} inclusion_tps={:.6} fee_settlement_tps={:.6} admission_us_p50_p95_p99_max={admission_latency:?} inclusion_us_p50_p95_p99_max={inclusion_latency:?} fee_settlement_us_p50_p95_p99_max={fee_settlement_latency:?} compute_utilization_mean_p50_p95_max={:?} rejected=0 fee_conserved=true tx_relay_interval_ms={} in_flight={} offer_mode={}",
        window.len(),
        window_span.as_micros(),
        window.len() as f64 / window_span.as_secs_f64(),
        workload.spends_per_wave as f64 / WAVE_INTERVAL.as_secs_f64(),
        submissions.len() as f64 / since_attempt(last_attempt),
        submissions.len() as f64 / since_attempt(last_admission),
        included_and_settled.len() as f64 / since_attempt(window[window_end].accepted),
        included_and_settled.len() as f64 / since_attempt(included_and_settled.values().map(|(_, settled)| *settled).max().unwrap()),
        utilization_summary(window_utilization),
        tx_relay_interval_ms.map_or_else(|| "default".to_string(), |ms| ms.to_string()),
        workload.in_flight,
        if open_loop { "open_loop" } else { "closed_loop" },
    );
    for node in nodes {
        node.disconnect().await.unwrap();
    }
    if workload.measure_mass_and_disk {
        report_disk_usage([&leader, &submitter, &follower], "converged");
    }
    follower.shutdown();
    submitter.shutdown();
    leader.shutdown();
    if workload.measure_mass_and_disk {
        report_disk_usage([&leader, &submitter, &follower], "stopped");
    }
}

// ---------------------------------------------------------------------------
// RPC admission capacity, measured without concurrent mining.
//
// The throughput workloads above couple RPC admission to block production, so
// admission above the ~1,535 TPS compute-mass inclusion ceiling is never
// observed in isolation. This workload funds a pool of independent spends,
// stops mining, and submits each step's spends to the submitter as fast as the
// configured concurrency allows. Mempools are drained by mining between steps,
// so every step starts from an empty mempool. Throughput is reported, never
// gated; only admission and final settlement correctness are asserted.
// ---------------------------------------------------------------------------

/// Spends per admission step. Override with KASCADE_SIMNET_ADMISSION_SPENDS_PER_STEP.
const ADMISSION_SPENDS_PER_STEP: usize = 3_000;
const ADMISSION_STEP_ENV: &str = "KASCADE_SIMNET_ADMISSION_SPENDS_PER_STEP";
/// (gRPC client connections, in-flight submissions per connection).
const ADMISSION_STEPS: [(usize, usize); 7] = [(1, 1), (1, 8), (1, 32), (1, 128), (4, 8), (4, 32), (8, 32)];
const ADMISSION_FAN_OUT: usize = 24;
const ADMISSION_DRAIN_BLOCKS: usize = 200;

fn admission_spends_per_step() -> usize {
    std::env::var(ADMISSION_STEP_ENV)
        .ok()
        .map(|value| value.parse::<usize>().unwrap_or_else(|_| panic!("{ADMISSION_STEP_ENV} must be an integer")))
        .map(|value| {
            assert!((100..=20_000).contains(&value), "{ADMISSION_STEP_ENV} must be in 100..=20000");
            value
        })
        .unwrap_or(ADMISSION_SPENDS_PER_STEP)
}

fn quantiles_us(mut samples: Vec<u128>) -> [u128; 4] {
    samples.sort_unstable();
    let pick = |q: f64| samples[((samples.len() - 1) as f64 * q).round() as usize];
    [pick(0.5), pick(0.95), pick(0.99), *samples.last().unwrap()]
}

async fn mempool_len(client: &GrpcClient) -> usize {
    client.get_mempool_entries(false, false).await.unwrap().len()
}

async fn drain_mempools(leader: &GrpcClient, miner: &Address, nodes: [&GrpcClient; 3]) -> (Hash, usize) {
    for blocks in 1..=ADMISSION_DRAIN_BLOCKS {
        let tip = submit_paced_native_block(leader, miner).await;
        let mut empty = true;
        for node in nodes {
            empty &= mempool_len(node).await == 0;
        }
        if empty {
            return (tip, blocks);
        }
    }
    panic!("mempools did not drain within {ADMISSION_DRAIN_BLOCKS} blocks");
}

async fn run_rpc_admission_capacity(runtime_workers: usize) {
    kaspa_alloc::init_allocator_with_default_settings();
    let per_step = admission_spends_per_step();
    let total = per_step * ADMISSION_STEPS.len();
    let temp = tempfile::tempdir().unwrap();
    let params = temp.path().join("rpc-admission.json");
    let mut blockrate = BlockrateParams::new::<5>();
    blockrate.coinbase_maturity = MATURITY;
    std::fs::write(
        &params,
        serde_json::json!({"skip_proof_of_work": false, "shielded_coinbase": false, "blockrate": blockrate}).to_string(),
    )
    .unwrap();
    let tx_relay_interval_ms = tx_relay_interval_override().or(Some(100));
    let args = Args { utxoindex: true, tx_relay_interval_ms, ..native_simnet_args(&params) };
    let mut leader = loopback_daemon(args.clone());
    let mut submitter = loopback_daemon(args.clone());
    let mut follower = loopback_daemon(args);
    let leader_rpc = leader.start().await;
    let submitter_rpc = submitter.start().await;
    let follower_rpc = follower.start().await;
    let nodes = [&leader_rpc, &submitter_rpc, &follower_rpc];
    connect(&leader, &submitter_rpc).await;
    connect(&leader, &follower_rpc).await;
    wait_for_peer_count(&leader_rpc, 2).await;
    for node in [&submitter_rpc, &follower_rpc] {
        wait_for_peer_count(node, 1).await;
    }
    let key = secp256k1::Keypair::from_seckey_slice(secp256k1::SECP256K1, &[9; 32]).unwrap();
    let receiver = secp256k1::Keypair::from_seckey_slice(secp256k1::SECP256K1, &[12; 32]).unwrap();
    let miner = Address::new(leader.network.into(), Version::PubKey, &key.x_only_public_key().0.serialize());
    let destination = Address::new(leader.network.into(), Version::PubKey, &receiver.x_only_public_key().0.serialize());
    for node in nodes {
        wait_for_sink(node, SIMNET_GENESIS.hash).await;
    }
    let funding_coinbases = total.div_ceil(ADMISSION_FAN_OUT);
    let mut anchor = SIMNET_GENESIS.hash;
    for _ in 0..funding_coinbases + MATURITY as usize + 3 {
        anchor = submit_paced_native_block(&leader_rpc, &miner).await;
    }
    let funding_ids = fan_out_funding(&leader_rpc, &miner, key, funding_coinbases, ADMISSION_FAN_OUT, &mut anchor).await;
    for node in nodes {
        wait_for_sink(node, anchor).await;
        assert_eq!(mempool_len(node).await, 0, "funding must leave every mempool empty");
    }
    let fee_amount = fee::calc_for_plain_standard_tx(1, 1);
    let spends = utils::fetch_spendable_utxos(&submitter_rpc, miner.clone(), MATURITY)
        .await
        .into_iter()
        .filter(|(input, entry)| !entry.is_coinbase && funding_ids.contains(&input.transaction_id))
        .take(total)
        .map(|(input, entry)| {
            let amount = entry.amount.checked_sub(fee_amount).unwrap();
            let output = TransactionOutput::new(amount, pay_to_address_script(&destination));
            Spend { input, amount, transaction: signed_native_transaction(input, entry, vec![output], key) }
        })
        .collect::<Vec<_>>();
    assert_eq!(spends.len(), total, "not enough funded outputs");
    println!(
        "phase6_rpc_admission_config runtime_workers={runtime_workers} host_cpus={} spends_per_step={per_step} steps={} fan_out={ADMISSION_FAN_OUT} tx_relay_interval_ms={} build={}",
        std::thread::available_parallelism().map_or(0, |cpus| cpus.get()),
        ADMISSION_STEPS.len(),
        tx_relay_interval_ms.unwrap(),
        if cfg!(debug_assertions) { "debug" } else { "release" },
    );

    let ticks_per_second = clock_ticks_per_second() as f64;
    for ((connections, in_flight), step_spends) in ADMISSION_STEPS.into_iter().zip(spends.chunks(per_step)) {
        for node in nodes {
            assert_eq!(mempool_len(node).await, 0, "each step must start from empty mempools");
        }
        let clients = submitter.new_clients(connections).await;
        let concurrency = connections * in_flight;
        let cpu_before = read_process_usage();
        let wall_start = Instant::now();
        let mut samples = stream::iter(step_spends.iter().enumerate())
            .map(|(position, spend)| submit_spend(&clients[position % connections], position, spend))
            .buffer_unordered(concurrency)
            .collect::<Vec<_>>()
            .await;
        let wall = wall_start.elapsed();
        let cpu_after = read_process_usage();
        samples.sort_unstable_by_key(|(_, sample)| sample.accepted);
        let n = samples.len();
        let first_attempt = samples.iter().map(|(_, sample)| sample.started).min().unwrap();
        let last_admission = samples.last().unwrap().1.accepted;
        let span = last_admission.duration_since(first_attempt).as_secs_f64();
        // Admission rate of the first and second half by admission order:
        // a falling second half means cost grows with mempool depth.
        let half = n / 2;
        let mid = samples[half - 1].1.accepted;
        let first_half_tps = half as f64 / mid.duration_since(first_attempt).as_secs_f64();
        let second_half_tps = (n - half) as f64 / last_admission.duration_since(mid).as_secs_f64();
        let latency = quantiles_us(samples.iter().map(|(_, s)| s.accepted.duration_since(s.started).as_micros()).collect());
        let cpu_cores = match (cpu_before, cpu_after) {
            (Some((before, _)), Some((after, rss))) => {
                format!("{:.3} rss_kb_end={rss}", (after - before) as f64 / ticks_per_second / wall.as_secs_f64())
            }
            _ => "unavailable".to_string(),
        };
        let submitter_depth = mempool_len(&submitter_rpc).await;
        assert_eq!(submitter_depth, n, "every admitted spend must be in the submitter mempool");
        // Relay lag: time until both peers hold every admitted spend.
        let relay_start = Instant::now();
        tokio::time::timeout(Duration::from_secs(60), async {
            while mempool_len(&leader_rpc).await < n || mempool_len(&follower_rpc).await < n {
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        })
        .await
        .expect("peers did not receive every admitted spend within 60 s");
        let relay_tail = relay_start.elapsed();
        println!(
            "phase6_rpc_admission_step connections={connections} in_flight_per_connection={in_flight} concurrency={concurrency} spends={n} admission_tps={:.1} first_half_tps={first_half_tps:.1} second_half_tps={second_half_tps:.1} admission_us_p50_p95_p99_max={latency:?} span_us={} process_cpu_cores={cpu_cores} peer_relay_tail_after_last_admission_us={}",
            n as f64 / span,
            (span * 1e6) as u64,
            (relay_tail + relay_start.duration_since(last_admission)).as_micros(),
        );
        for client in clients {
            client.disconnect().await.unwrap();
        }
        let (tip, blocks) = drain_mempools(&leader_rpc, &miner, nodes).await;
        anchor = tip;
        println!("phase6_rpc_admission_drain connections={connections} in_flight_per_connection={in_flight} blocks={blocks}");
    }

    for node in nodes {
        wait_for_sink(node, anchor).await;
        let utxos = node.get_utxos_by_addresses(vec![destination.clone()]).await.unwrap();
        let settled = utxos.iter().map(|entry| TransactionOutpoint::from(entry.outpoint)).collect::<HashSet<_>>();
        for spend in &spends {
            assert!(settled.contains(&TransactionOutpoint::new(spend.transaction.id(), 0)), "spend must settle on all three nodes");
        }
        assert_eq!(mempool_len(node).await, 0);
    }
    println!("phase6_rpc_admission_settled spends={total} nodes=3 rejected=0");
    for node in nodes {
        node.disconnect().await.unwrap();
    }
    follower.shutdown();
    submitter.shutdown();
    leader.shutdown();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "dedicated RPC admission capacity sweep without concurrent mining"]
async fn phase6_measures_rpc_admission_capacity_with_2_driver_workers() {
    run_rpc_admission_capacity(2).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "dedicated RPC admission capacity sweep without concurrent mining"]
async fn phase6_measures_rpc_admission_capacity_with_4_driver_workers() {
    run_rpc_admission_capacity(4).await;
}
