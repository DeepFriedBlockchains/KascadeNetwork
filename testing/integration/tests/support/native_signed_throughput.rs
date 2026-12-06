use super::*;
use futures_util::{StreamExt, stream};
use kaspa_consensus_core::{config::params::BlockrateParams, mass::MassCalculator};
use std::collections::HashMap;
use std::{fs, io};
use tokio::time::{Instant, sleep_until};

const MATURITY: u64 = 2;
const BLOCK_INTERVAL: Duration = Duration::from_millis(200);
const WAVE_INTERVAL: Duration = Duration::from_millis(400);
const SAMPLE_INTERVAL: Duration = Duration::from_millis(50);
const NODE_NAMES: [&str; 3] = ["miner", "submitter", "follower"];

struct Workload {
    blocks: usize,
    spends: usize,
    spends_per_wave: usize,
    observe_mempools: bool,
    measure_mass_and_disk: bool,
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
}

struct SubmissionSample {
    started: Instant,
    accepted: Instant,
}

#[derive(Default)]
struct MempoolSamples {
    first_seen: HashMap<Hash, Instant>,
    depth: Vec<(Instant, usize)>,
    peak: usize,
    samples: usize,
}

async fn submit_waves(client: &GrpcClient, spends: &[Spend], spends_per_wave: usize, in_flight: usize) -> Vec<SubmissionSample> {
    let mut submissions = Vec::with_capacity(spends.len());
    let mut deadline = Instant::now();
    for wave in spends.chunks(spends_per_wave) {
        sleep_until(deadline).await;
        deadline = Instant::now() + WAVE_INTERVAL;
        let mut wave_samples = stream::iter(wave.iter().enumerate())
            .map(|(position, spend)| async move {
                let id = spend.transaction.id();
                let started = Instant::now();
                let accepted = client
                    .submit_transaction((&spend.transaction).into(), false)
                    .await
                    .unwrap_or_else(|error| panic!("submission {id} at wave position {position} rejected: {error}"));
                assert_eq!(accepted, id);
                (position, SubmissionSample { started, accepted: Instant::now() })
            })
            .buffer_unordered(in_flight)
            .collect::<Vec<_>>()
            .await;
        // The evidence joins admission timestamps to the original spend order.
        wave_samples.sort_unstable_by_key(|(position, _)| *position);
        submissions.extend(wave_samples.into_iter().map(|(_, sample)| sample));
    }
    submissions
}

async fn mine_workload(
    client: &GrpcClient,
    miner: &Address,
    spends_by_id: &HashMap<Hash, &Spend>,
    block_count: usize,
) -> Vec<NativeBlockSample> {
    let mut native_blocks = Vec::with_capacity(block_count);
    let mut deadline = Instant::now();
    for _ in 0..block_count {
        sleep_until(deadline).await;
        let started = Instant::now();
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
        native_blocks.push(NativeBlockSample { hash, included, started, accepted: Instant::now() });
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
            sample.depth.push((observed, entries.len()));
            sample.samples += 1;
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
    run_workload(Workload { blocks: 40, spends: 40, spends_per_wave: 4, observe_mempools: false, measure_mass_and_disk: false }).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "dedicated progressive native signed workload and evidence gate"]
async fn phase6_measures_progressive_native_signed_settlement_throughput() {
    run_workload(Workload { blocks: 80, spends: 192, spends_per_wave: 16, observe_mempools: true, measure_mass_and_disk: false })
        .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "dedicated higher-rate native signed workload and evidence gate"]
async fn phase6_measures_500_native_signed_spends_at_100_offered_tps() {
    // Forty spends per 400 ms wave are a nominal 100 TPS offer. The observed
    // submission, admission, inclusion and fee settlement rates are separate.
    run_workload(Workload { blocks: 100, spends: 500, spends_per_wave: 40, observe_mempools: true, measure_mass_and_disk: true })
        .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "dedicated longer native signed workload and evidence gate"]
async fn phase6_measures_1000_native_signed_spends_at_100_offered_tps() {
    run_workload(Workload { blocks: 100, spends: 1_000, spends_per_wave: 40, observe_mempools: true, measure_mass_and_disk: true })
        .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "dedicated longer native signed workload and evidence gate"]
async fn phase6_measures_5000_native_signed_spends_at_100_offered_tps() {
    run_workload(Workload { blocks: 300, spends: 5_000, spends_per_wave: 40, observe_mempools: true, measure_mass_and_disk: true })
        .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "dedicated extended native signed workload and evidence gate"]
async fn phase6_measures_10000_native_signed_spends_at_100_offered_tps() {
    run_workload(Workload { blocks: 600, spends: 10_000, spends_per_wave: 40, observe_mempools: true, measure_mass_and_disk: true })
        .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "dedicated sustained 250 TPS native signed offer and evidence gate"]
async fn phase6_measures_5000_native_signed_spends_at_250_offered_tps() {
    run_workload(Workload { blocks: 300, spends: 5_000, spends_per_wave: 100, observe_mempools: true, measure_mass_and_disk: true })
        .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "dedicated sustained 500 TPS native signed offer and evidence gate"]
async fn phase6_measures_5000_native_signed_spends_at_500_offered_tps() {
    run_workload(Workload { blocks: 300, spends: 5_000, spends_per_wave: 200, observe_mempools: true, measure_mass_and_disk: true })
        .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "dedicated bounded-concurrency 500 TPS native signed offer"]
async fn phase6_measures_5000_native_signed_spends_at_500_concurrent_offered_tps() {
    let workload = Workload { blocks: 300, spends: 5_000, spends_per_wave: 200, observe_mempools: true, measure_mass_and_disk: true };
    run_workload_with_concurrency(workload, 8).await;
}

async fn run_workload(workload: Workload) {
    run_workload_with_concurrency(workload, 1).await;
}

async fn run_workload_with_concurrency(workload: Workload, in_flight: usize) {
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
    let args = Args { utxoindex: true, ..native_simnet_args(&params) };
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
    let mut anchor = SIMNET_GENESIS.hash;
    for height in 0..workload.spends + MATURITY as usize + 3 {
        let start = Instant::now();
        anchor = submit_native_block(&leader_rpc, &miner, height == 0).await;
        sleep_until(start + BLOCK_INTERVAL).await;
    }
    for node in nodes {
        wait_for_sink(node, anchor).await;
        assert!(node.get_server_info().await.unwrap().is_synced);
    }
    let fee_amount = fee::calc_for_plain_standard_tx(1, 1);
    let spends = utils::fetch_spendable_utxos(&submitter_rpc, miner.clone(), MATURITY)
        .await
        .into_iter()
        .filter(|(_, entry)| entry.is_coinbase)
        .take(workload.spends)
        .map(|(input, entry)| Spend {
            input,
            amount: entry.amount.checked_sub(fee_amount).unwrap(),
            transaction: signed_spend(input, entry, &destination, key, fee_amount),
        })
        .collect::<Vec<_>>();
    let spends_by_id = spends.iter().map(|spend| (spend.transaction.id(), spend)).collect::<HashMap<_, _>>();
    assert_eq!(spends_by_id.len(), workload.spends);
    sample_resources(nodes, "before").await;
    if workload.measure_mass_and_disk {
        report_disk_usage([&leader, &submitter, &follower], "before");
    }

    // Mining never waits for a wave to propagate. This is a real queued
    // workload; the existing idle-inventory qualification remains distinct.
    let start = Instant::now();
    let paced_work = async {
        tokio::join!(
            submit_waves(&submitter_rpc, &spends, workload.spends_per_wave, in_flight),
            mine_workload(&leader_rpc, &miner, &spends_by_id, workload.blocks)
        )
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
    assert_eq!(native.len(), workload.blocks);
    assert!(native.windows(2).all(|pair| pair[1].started.duration_since(pair[0].started) >= BLOCK_INTERVAL));

    for (block, sample) in native.iter().enumerate() {
        println!("phase6_native_signed_throughput_block block={block} hash={} included={}", sample.hash, sample.included.len());
    }
    if workload.observe_mempools {
        for (name, sample) in NODE_NAMES.into_iter().zip(mempools) {
            assert!(sample.samples > 0);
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
            for (observed, depth) in sample.depth {
                let elapsed_us = observed.duration_since(start).as_micros();
                println!("phase6_native_signed_throughput_backlog node={name} elapsed_us={elapsed_us} depth={depth}");
            }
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
        workload.blocks,
        submissions.len(),
        submissions.len(),
        included_and_settled.len(),
        workload.spends as u64 * fee_amount,
        (workload.blocks - 1) as f64 / span.as_secs_f64(),
        submissions.len() as f64 / last_attempt.duration_since(start).as_secs_f64(),
        submissions.len() as f64 / last_admission.duration_since(start).as_secs_f64(),
        included_and_settled.len() as f64 / last_inclusion.as_secs_f64(),
        included_and_settled.len() as f64 / last_settlement.as_secs_f64(),
        last_inclusion.as_micros(),
        last_settlement.as_micros(),
        observed_convergence.as_micros()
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
