use super::*;
use kaspa_consensus_core::config::params::BlockrateParams;
use std::collections::HashMap;
use tokio::time::{Instant, sleep_until};

const MATURITY: u64 = 2;
const CONNECTED_BLOCKS: usize = 40;
const SPENDS: usize = 40;
const SPENDS_PER_WAVE: usize = 4;
const BLOCK_INTERVAL: Duration = Duration::from_millis(200);
const WAVE_INTERVAL: Duration = Duration::from_millis(400);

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

async fn submit_waves(client: &GrpcClient, spends: &[Spend]) -> Vec<Instant> {
    let mut accepted = Vec::with_capacity(spends.len());
    let mut deadline = Instant::now();
    for wave in spends.chunks(SPENDS_PER_WAVE) {
        sleep_until(deadline).await;
        deadline = Instant::now() + WAVE_INTERVAL;
        for spend in wave {
            let id = spend.transaction.id();
            assert_eq!(client.submit_transaction((&spend.transaction).into(), false).await.unwrap(), id);
            accepted.push(Instant::now());
        }
    }
    accepted
}

async fn mine_workload(client: &GrpcClient, miner: &Address, spends_by_id: &HashMap<Hash, &Spend>) -> Vec<NativeBlockSample> {
    let mut native_blocks = Vec::with_capacity(CONNECTED_BLOCKS);
    let mut deadline = Instant::now();
    for _ in 0..CONNECTED_BLOCKS {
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

async fn sample_resources(nodes: [&GrpcClient; 3], stage: &str) {
    for (name, client) in ["miner", "submitter", "follower"].into_iter().zip(nodes) {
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

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "dedicated native signed workload and evidence gate"]
async fn phase6_measures_pipelined_native_signed_settlement_throughput() {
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
    for height in 0..SPENDS + MATURITY as usize + 3 {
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
        .take(SPENDS)
        .map(|(input, entry)| Spend {
            input,
            amount: entry.amount.checked_sub(fee_amount).unwrap(),
            transaction: signed_spend(input, entry, &destination, key, fee_amount),
        })
        .collect::<Vec<_>>();
    let spends_by_id = spends.iter().map(|spend| (spend.transaction.id(), spend)).collect::<HashMap<_, _>>();
    assert_eq!(spends_by_id.len(), SPENDS);
    sample_resources(nodes, "before").await;

    // Mining never waits for a wave to propagate. This is a real queued
    // workload; the existing idle-inventory qualification remains distinct.
    let start = Instant::now();
    let (accepted, native) = tokio::join!(submit_waves(&submitter_rpc, &spends), mine_workload(&leader_rpc, &miner, &spends_by_id));
    assert_eq!(accepted.len(), SPENDS);
    assert_eq!(native.len(), CONNECTED_BLOCKS);
    assert!(native.windows(2).all(|pair| pair[1].started.duration_since(pair[0].started) >= BLOCK_INTERVAL));

    let mut inclusion = HashMap::with_capacity(SPENDS);
    for block in &native {
        for id in &block.included {
            assert!(inclusion.insert(*id, block.accepted).is_none(), "fixture spend included twice");
        }
    }
    assert_eq!(inclusion.len(), SPENDS, "all offered spends must settle within the bounded native block workload");
    assert!(native.iter().filter(|block| !block.included.is_empty()).count() >= 3, "workload must settle across distinct blocks");
    let last_inclusion = inclusion.values().max().unwrap().duration_since(start);
    for (spend, submitted) in spends.iter().zip(&accepted) {
        let included = inclusion[&spend.transaction.id()];
        println!(
            "phase6_native_signed_throughput_spend id={} submitted_us={} included_us={}",
            spend.transaction.id(),
            submitted.duration_since(start).as_micros(),
            included.duration_since(start).as_micros()
        );
    }

    let tip = submit_native_block(&leader_rpc, &miner, false).await;
    let fanout_started = Instant::now();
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
    for (source, &child_hash) in native.iter().zip(&selected[1..]) {
        let parent = leader_rpc.get_block(source.hash, true).await.unwrap();
        let child = leader_rpc.get_block(child_hash, true).await.unwrap();
        let subsidy = coinbase.deserialize_coinbase_payload(&parent.transactions[0].payload).unwrap().subsidy;
        assert!(subsidy > 0);
        let fees = u64::try_from(source.included.len()).unwrap() * fee_amount;
        assert_eq!(child.transactions[0].outputs.iter().map(|output| output.value).sum::<u64>(), subsidy + fees);
    }
    let span = native.last().unwrap().accepted.duration_since(native[0].accepted);
    println!(
        "phase6_native_signed_throughput_summary blocks={CONNECTED_BLOCKS} spends={SPENDS} fees={} measured_bps={:.6} measured_settlement_tps={:.6} workload_start_to_last_inclusion_us={} all_tip_observation_us={} tip={tip}",
        SPENDS as u64 * fee_amount,
        (CONNECTED_BLOCKS - 1) as f64 / span.as_secs_f64(),
        SPENDS as f64 / last_inclusion.as_secs_f64(),
        last_inclusion.as_micros(),
        observed_convergence.as_micros()
    );
    for node in nodes {
        node.disconnect().await.unwrap();
    }
    follower.shutdown();
    submitter.shutdown();
    leader.shutdown();
}
