use super::*;
use kaspa_consensus_core::{config::params::BlockrateParams, mass::MassCalculator};
use std::collections::HashMap;
use std::{fs, io};
use tokio::{
    sync::watch,
    time::{Instant, sleep_until},
};

const MATURITY: u64 = 2;
const BLOCK_INTERVAL: Duration = Duration::from_millis(200);
const WAVE_INTERVAL: Duration = Duration::from_millis(400);
const SAMPLE_INTERVAL: Duration = Duration::from_millis(50);
const EARLY_WAKE_GUARD: Duration = Duration::from_millis(2);
const NODE_NAMES: [&str; 3] = ["miner", "submitter", "follower"];

struct Workload {
    blocks: usize,
    spends: usize,
    spends_per_wave: usize,
    observe_mempools: bool,
    measure_mass_and_disk: bool,
    restart_follower: bool,
    early_wake_guard: bool,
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
}

async fn submit_waves(client: &GrpcClient, spends: &[Spend], spends_per_wave: usize) -> Vec<SubmissionSample> {
    let mut submissions = Vec::with_capacity(spends.len());
    let mut deadline = Instant::now();
    for wave in spends.chunks(spends_per_wave) {
        sleep_until(deadline).await;
        deadline = Instant::now() + WAVE_INTERVAL;
        for spend in wave {
            let id = spend.transaction.id();
            let started = Instant::now();
            let accepted = client
                .submit_transaction((&spend.transaction).into(), false)
                .await
                .unwrap_or_else(|error| panic!("submission {id} rejected after {} admissions: {error}", submissions.len()));
            assert_eq!(accepted, id);
            submissions.push(SubmissionSample { started, accepted: Instant::now() });
        }
    }
    submissions
}

async fn mine_workload(
    client: &GrpcClient,
    miner: &Address,
    spends_by_id: &HashMap<Hash, &Spend>,
    block_count: usize,
    early_wake_guard: bool,
    progress: Option<&watch::Sender<(usize, Hash)>>,
) -> Vec<NativeBlockSample> {
    let mut native_blocks = Vec::with_capacity(block_count);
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
        native_blocks.push(NativeBlockSample { hash, included, started, accepted: Instant::now(), deadline_lateness, active_wait });
        if let Some(progress) = progress {
            progress.send_replace((native_blocks.len(), hash));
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
    run_workload(Workload {
        blocks: 40,
        spends: 40,
        spends_per_wave: 4,
        observe_mempools: false,
        measure_mass_and_disk: false,
        restart_follower: false,
        early_wake_guard: false,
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
        restart_follower: false,
        early_wake_guard,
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
        restart_follower: false,
        early_wake_guard: false,
    })
    .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "dedicated sustained native mixed pacing comparison"]
async fn phase6_compares_sustained_native_mixed_pacing() {
    let early_wake_guard = std::env::var_os("KASCADE_SIMNET_TEST_EARLY_WAKE").is_some();
    run_workload(Workload {
        blocks: 400,
        spends: 160,
        spends_per_wave: 1,
        observe_mempools: true,
        measure_mass_and_disk: true,
        restart_follower: false,
        early_wake_guard,
    })
    .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "dedicated sustained native signed follower recovery gate"]
async fn phase6_recovers_restarted_follower_during_sustained_native_signed_load() {
    run_workload(Workload {
        blocks: 400,
        spends: 160,
        spends_per_wave: 1,
        observe_mempools: false,
        measure_mass_and_disk: true,
        restart_follower: true,
        early_wake_guard: true,
    })
    .await;
}

struct FollowerRecovery {
    first_offline: usize,
    last_offline: usize,
    observed_at: usize,
    reopened_sink: Hash,
    target: Hash,
    reopen_time: Duration,
    recovery_time: Duration,
}

async fn restart_during_workload(
    leader: &Daemon,
    leader_rpc: &GrpcClient,
    control_rpc: &GrpcClient,
    mut follower: Daemon,
    follower_rpc: GrpcClient,
    mut progress: watch::Receiver<(usize, Hash)>,
) -> (Daemon, GrpcClient, FollowerRecovery) {
    const UNAVAILABLE_BLOCKS: usize = 20;
    drop(
        tokio::time::timeout(Duration::from_secs(30), progress.wait_for(|(count, _)| *count >= 40))
            .await
            .expect("signed workload did not reach the restart point")
            .unwrap(),
    );
    let pre_stop = follower_rpc.get_block_dag_info().await.unwrap();
    let stopping = Instant::now();
    follower_rpc.disconnect().await.unwrap();
    drop(follower_rpc);
    // Joining the daemon's worker threads on the blocking pool lets the
    // paced workload keep running while the original data directory closes.
    follower = tokio::task::spawn_blocking(move || follower.restart(10)).await.unwrap();
    wait_for_peer_count(leader_rpc, 1).await;
    let first_offline = progress.borrow().0;
    let follower_rpc = follower.start().await;
    let reopen_time = stopping.elapsed();
    assert!(follower_rpc.get_connected_peer_info().await.unwrap().peer_info.is_empty());
    let reopened = follower_rpc.get_block_dag_info().await.unwrap();
    assert!(reopened.virtual_daa_score >= pre_stop.virtual_daa_score, "reopen lost the last observed follower state");
    let reopened_sink = reopened.sink;
    let persisted = follower_rpc.get_virtual_chain_from_block(pre_stop.sink, false, None).await.unwrap();
    assert!(persisted.removed_chain_block_hashes.is_empty());
    assert_eq!(persisted.added_chain_block_hashes.last().copied().unwrap_or(pre_stop.sink), reopened_sink);
    let (last_offline, target) =
        *tokio::time::timeout(Duration::from_secs(30), progress.wait_for(|(count, _)| *count >= first_offline + UNAVAILABLE_BLOCKS))
            .await
            .expect("signed workload did not produce the offline suffix")
            .unwrap();
    assert!(follower_rpc.get_block(target, false).await.is_err(), "offline follower already has the recovery target");
    let expected = leader_rpc.get_virtual_chain_from_block(reopened_sink, false, None).await.unwrap();
    assert!(expected.removed_chain_block_hashes.is_empty());
    let expected_end = expected.added_chain_block_hashes.iter().position(|hash| *hash == target).unwrap();
    let expected_prefix = &expected.added_chain_block_hashes[..=expected_end];
    wait_for_selected_prefix(control_rpc, reopened_sink, expected_prefix).await;
    assert_eq!(leader_rpc.get_connected_peer_info().await.unwrap().peer_info.len(), 1);
    let reconnecting = Instant::now();
    connect(leader, &follower_rpc).await;
    wait_for_selected_prefix(&follower_rpc, reopened_sink, expected_prefix).await;
    let observed_at = progress.borrow().0;
    let recovery_time = reconnecting.elapsed();
    (
        follower,
        follower_rpc,
        FollowerRecovery { first_offline, last_offline, observed_at, reopened_sink, target, reopen_time, recovery_time },
    )
}

async fn wait_for_selected_prefix(client: &GrpcClient, anchor: Hash, expected: &[Hash]) {
    tokio::time::timeout(Duration::from_secs(30), async {
        loop {
            let chain = client.get_virtual_chain_from_block(anchor, false, None).await.unwrap();
            assert!(chain.removed_chain_block_hashes.is_empty());
            if chain.added_chain_block_hashes.len() >= expected.len() {
                assert_eq!(&chain.added_chain_block_hashes[..expected.len()], expected);
                return;
            }
            tokio::time::sleep(SAMPLE_INTERVAL).await;
        }
    })
    .await
    .expect("peer did not select the expected signed-load prefix while mining");
}

async fn run_workload(workload: Workload) {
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
    let (progress, progress_rx) = watch::channel((0, anchor));
    let paced_work = async {
        tokio::join!(
            submit_waves(&submitter_rpc, &spends, workload.spends_per_wave),
            mine_workload(
                &leader_rpc,
                &miner,
                &spends_by_id,
                workload.blocks,
                workload.early_wake_guard,
                workload.restart_follower.then_some(&progress)
            )
        )
    };
    let mut mempools: [MempoolSamples; 3] = std::array::from_fn(|_| MempoolSamples::default());
    let ((submissions, native), mut follower, follower_rpc, recovery) = if workload.restart_follower {
        assert!(!workload.observe_mempools, "normal sampler assumes a live follower RPC");
        let (work, (follower, follower_rpc, recovery)) = tokio::join!(
            paced_work,
            restart_during_workload(&leader, &leader_rpc, &submitter_rpc, follower, follower_rpc, progress_rx)
        );
        (work, follower, follower_rpc, Some(recovery))
    } else {
        let work = if workload.observe_mempools {
            tokio::select! {
                result = paced_work => result,
                _ = observe_mempools(nodes, &mut mempools) => unreachable!(),
            }
        } else {
            paced_work.await
        };
        (work, follower, follower_rpc, None)
    };
    let nodes = [&leader_rpc, &submitter_rpc, &follower_rpc];
    assert_eq!(submissions.len(), workload.spends);
    assert_eq!(native.len(), workload.blocks);
    let min_start_gap = native.windows(2).map(|pair| pair[1].started.duration_since(pair[0].started)).min().unwrap();
    assert!(min_start_gap >= BLOCK_INTERVAL);
    let start_span = native.last().unwrap().started.duration_since(native[0].started);
    let submission_span = submissions.last().unwrap().started.duration_since(submissions[0].started);
    let blocks_with_spends = native.iter().filter(|block| !block.included.is_empty()).count();
    println!(
        "phase6_native_signed_throughput_cadence min_start_gap_us={} start_span_us={} submission_span_us={} blocks_with_spends={blocks_with_spends}",
        min_start_gap.as_micros(),
        start_span.as_micros(),
        submission_span.as_micros(),
    );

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

    if let Some(recovery) = recovery {
        let offline = &native[recovery.first_offline..recovery.last_offline];
        assert_eq!(offline.last().unwrap().hash, recovery.target);
        let offline_signed_blocks = offline.iter().filter(|sample| !sample.included.is_empty()).count();
        assert!(offline_signed_blocks > 0, "the controlled offline span must include signed work");
        assert!(recovery.observed_at < native.len(), "follower recovery must complete before mining stops");
        sleep_until(native.last().unwrap().started + BLOCK_INTERVAL).await;
        println!(
            "phase6_native_signed_restart target={} reopened_sink={} offline_blocks={} offline_signed_blocks={offline_signed_blocks} recovered_after_blocks={} reopen_us={} recovery_us={}",
            recovery.target,
            recovery.reopened_sink,
            offline.len(),
            recovery.observed_at,
            recovery.reopen_time.as_micros(),
            recovery.recovery_time.as_micros(),
        );
    }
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
    assert!(blocks_with_spends >= 3, "workload must settle across distinct blocks");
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
        for spend in &spends {
            let output = TransactionOutpoint::new(spend.transaction.id(), 0);
            let entry = utxos.iter().find(|item| item.outpoint == output.into()).expect("spend must settle on all three nodes");
            assert_eq!(entry.address.as_ref(), Some(&destination));
            assert_eq!(entry.utxo_entry.amount, spend.amount);
            assert!(!entry.utxo_entry.is_coinbase);
            assert!(!utxos.iter().any(|item| item.outpoint == spend.input.into()));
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
    let last_submission = submissions.last().unwrap();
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
        submissions.len() as f64 / last_submission.started.duration_since(start).as_secs_f64(),
        submissions.len() as f64 / last_submission.accepted.duration_since(start).as_secs_f64(),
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
