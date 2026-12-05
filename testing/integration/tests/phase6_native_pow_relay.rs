#![cfg(feature = "phase6-staging-preview")]

use kaspa_addresses::{Address, Version};
use kaspa_consensus::processes::coinbase::CoinbaseManager;
use kaspa_consensus_core::{
    config::params::{SIMNET_GENESIS, SIMNET_PARAMS},
    constants::TX_VERSION_TOCCATA,
    header::Header,
    sign::sign,
    subnets::SUBNETWORK_ID_NATIVE,
    tx::{MutableTransaction, Transaction, TransactionInput, TransactionOutpoint, TransactionOutput, UtxoEntry},
};
use kaspa_grpc_client::GrpcClient;
use kaspa_hashes::Hash;
use kaspa_math::{Uint256, Uint320};
use kaspa_pow::State;
use kaspa_rpc_core::{RpcRawBlock, RpcUtxoEntry, SubmitBlockRejectReason, SubmitBlockReport, api::rpc::RpcApi};
use kaspa_testing_integration::common::{
    daemon::{ClientManager, Daemon},
    fee, utils,
};
use kaspa_txscript::pay_to_address_script;
use kaspa_utils::networking::ContextualNetAddress;
use kaspa_wrpc_server::address::WrpcNetAddress;
use kaspad_lib::args::Args;
use std::{path::Path, sync::Arc, time::Duration};

#[path = "support/native_signed_throughput.rs"]
mod native_signed_throughput;

fn native_simnet_args(params: &Path) -> Args {
    Args {
        simnet: true,
        enable_unsynced_mining: true,
        unsafe_rpc: true,
        disable_upnp: true,
        disable_dns_seeding: true,
        outbound_target: 0,
        override_params_file: Some(params.to_string_lossy().into_owned()),
        ..Default::default()
    }
}

async fn wait_for_sink(client: &GrpcClient, expected: Hash) {
    tokio::time::timeout(Duration::from_secs(30), async {
        loop {
            if client.get_block_dag_info().await.unwrap().sink == expected {
                return;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    })
    .await
    .unwrap_or_else(|_| panic!("node did not validate native proof-of-work block {expected}"));
}

fn solve_native_block(block: &mut RpcRawBlock) -> Hash {
    let candidate = Header::try_from(&block.header).unwrap();
    assert!(candidate.aux_pow.is_none());
    let state = State::new(&candidate);
    block.header.nonce = (0..16_384).find(|nonce| state.check_pow(*nonce).0).expect("fixture should mine an easy native nonce");
    Header::try_from(&block.header).unwrap().hash
}

async fn connect(first: &Daemon, second_client: &GrpcClient) {
    second_client.add_peer(format!("127.0.0.1:{}", first.p2p_port).try_into().unwrap(), true).await.unwrap();
    tokio::time::timeout(Duration::from_secs(15), async {
        while second_client.get_connected_peer_info().await.unwrap().peer_info.is_empty() {
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    })
    .await
    .expect("Simnet nodes did not connect");
}

async fn submit_solved_block(client: &GrpcClient, block: RpcRawBlock, expected: Hash) {
    let response = client.submit_block(block, false).await.unwrap();
    assert!(response.report.is_success(), "valid native proof of work rejected: {}", response.reject_detail);
    wait_for_sink(client, expected).await;
}

async fn submit_native_block_at(client: &GrpcClient, miner: &Address, timestamp: u64) -> Hash {
    let mut block = client.get_block_template(miner.clone(), vec![]).await.unwrap().block;
    block.header.timestamp = timestamp;
    let hash = solve_native_block(&mut block);
    submit_solved_block(client, block, hash).await;
    hash
}

async fn submit_native_block(client: &GrpcClient, miner: &Address, reject_invalid_nonce: bool) -> Hash {
    let block = client.get_block_template(miner.clone(), vec![]).await.unwrap().block;
    if reject_invalid_nonce {
        let mut invalid = block.clone();
        let state = State::new(&Header::try_from(&invalid.header).unwrap());
        invalid.header.nonce =
            (0..16_384).find(|nonce| !state.check_pow(*nonce).0).expect("fixture should have a nonce above its target");
        let response = client.submit_block(invalid, false).await.unwrap();
        assert!(matches!(response.report, SubmitBlockReport::Reject(SubmitBlockRejectReason::BlockInvalid)));
    }

    submit_native_template(client, block).await
}

async fn submit_native_template(client: &GrpcClient, mut block: RpcRawBlock) -> Hash {
    let expected = solve_native_block(&mut block);
    submit_solved_block(client, block, expected).await;
    expected
}

fn signed_spend(
    input: TransactionOutpoint,
    entry: UtxoEntry,
    destination: &Address,
    key: secp256k1::Keypair,
    fee: u64,
) -> Transaction {
    assert!(entry.is_coinbase);
    let amount = entry.amount.checked_sub(fee).unwrap();
    let tx = Transaction::new(
        TX_VERSION_TOCCATA,
        vec![TransactionInput::new_with_compute_budget(input, vec![], 0, 0)],
        vec![TransactionOutput::new(amount, pay_to_address_script(destination))],
        0,
        SUBNETWORK_ID_NATIVE,
        0,
        vec![],
    );
    let mut signed = sign(MutableTransaction::with_entries(tx, vec![entry]), key).tx;
    signed.finalize();
    signed
}

async fn settled_output(
    client: &GrpcClient,
    miner: &Address,
    destination: &Address,
    input: TransactionOutpoint,
    output: TransactionOutpoint,
) -> RpcUtxoEntry {
    tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            let utxos = client.get_utxos_by_addresses(vec![miner.clone(), destination.clone()]).await.unwrap();
            if let Some(settled) = utxos.iter().find(|item| item.outpoint == output.into()) {
                assert_eq!(settled.address.as_ref(), Some(destination));
                assert!(!utxos.iter().any(|item| item.outpoint == input.into()));
                return settled.utxo_entry.clone();
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    })
    .await
    .expect("peer did not settle the signed spend")
}

#[tokio::test(flavor = "multi_thread", worker_threads = 1)]
async fn phase6_native_signed_fee_settles_and_reopens_across_peers() {
    verify_native_signed_settlements(1, 1).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 1)]
async fn phase6_native_signed_batches_settle_and_reopen_across_peers() {
    verify_native_signed_settlements(4, 2).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 1)]
async fn phase6_native_signed_conflict_reorg_preserves_winning_utxo() {
    kaspa_alloc::init_allocator_with_default_settings();
    const MATURITY: u64 = 2;
    let temp = tempfile::tempdir().unwrap();
    let params = temp.path().join("native-signed-reorg.json");
    let mut blockrate = SIMNET_PARAMS.blockrate.clone();
    blockrate.coinbase_maturity = MATURITY;
    std::fs::write(
        &params,
        serde_json::json!({"skip_proof_of_work": false, "shielded_coinbase": false, "blockrate": blockrate}).to_string(),
    )
    .unwrap();
    let args = Args { utxoindex: true, ..native_simnet_args(&params) };
    let mut leader = loopback_daemon(args.clone());
    let mut relay = loopback_daemon(args.clone());
    let mut isolated = loopback_daemon(args);
    let leader_rpc = leader.start().await;
    let relay_rpc = relay.start().await;
    let isolated_rpc = isolated.start().await;
    let leader_p2p = format!("127.0.0.1:{}", leader.p2p_port).try_into().unwrap();
    connect(&leader, &relay_rpc).await;
    isolated_rpc.add_peer(leader_p2p, false).await.unwrap();
    wait_for_peer_count(&leader_rpc, 2).await;
    wait_for_peer_count(&isolated_rpc, 1).await;

    let key = secp256k1::Keypair::from_seckey_slice(secp256k1::SECP256K1, &[9; 32]).unwrap();
    let miner = Address::new(leader.network.into(), Version::PubKey, &key.x_only_public_key().0.serialize());
    let recipient = |seed| {
        let secret = secp256k1::Keypair::from_seckey_slice(secp256k1::SECP256K1, &[seed; 32]).unwrap();
        Address::new(leader.network.into(), Version::PubKey, &secret.x_only_public_key().0.serialize())
    };
    let losing_destination = recipient(12);
    let winning_destination = recipient(13);
    let mut anchor = SIMNET_GENESIS.hash;
    for _ in 0..MATURITY + 3 {
        anchor = submit_native_block(&leader_rpc, &miner, false).await;
        wait_for_sink(&relay_rpc, anchor).await;
        wait_for_sink(&isolated_rpc, anchor).await;
        tokio::time::sleep(Duration::from_secs(1)).await;
    }
    let (input, entry) = utils::fetch_spendable_utxos(&leader_rpc, miner.clone(), MATURITY).await.into_iter().next().unwrap();
    let fee = fee::calc_for_plain_standard_tx(1, 1);
    let amount = entry.amount - fee;
    let losing = signed_spend(input, entry.clone(), &losing_destination, key, fee);
    let winning = signed_spend(input, entry, &winning_destination, key, fee);
    let losing_out = TransactionOutpoint::new(losing.id(), 0);
    let winning_out = TransactionOutpoint::new(winning.id(), 0);

    let loopback = "127.0.0.1".parse().unwrap();
    isolated_rpc.ban(loopback).await.unwrap();
    wait_for_peer_count(&isolated_rpc, 0).await;
    wait_for_peer_count(&leader_rpc, 1).await;

    assert_eq!(isolated_rpc.submit_transaction((&losing).into(), false).await.unwrap(), losing.id());
    let losing_block = submit_native_block(&isolated_rpc, &miner, false).await;
    let losing_tip = submit_native_block(&isolated_rpc, &miner, false).await;
    assert_eq!(settled_output(&isolated_rpc, &miner, &losing_destination, input, losing_out).await.amount, amount);

    assert_eq!(leader_rpc.submit_transaction((&winning).into(), false).await.unwrap(), winning.id());
    let mut winning_chain = Vec::new();
    for _ in 0..5 {
        let block = submit_native_block(&leader_rpc, &miner, false).await;
        wait_for_sink(&relay_rpc, block).await;
        winning_chain.push(block);
    }
    let winning_tip = *winning_chain.last().unwrap();
    let expected = settled_output(&leader_rpc, &miner, &winning_destination, input, winning_out).await;
    assert_eq!(expected.amount, amount);
    assert!(isolated_rpc.get_block(winning_tip, false).await.is_err());
    assert!(leader_rpc.get_block(losing_tip, false).await.is_err());

    isolated_rpc.unban(loopback).await.unwrap();
    isolated_rpc.add_peer(leader_p2p, false).await.unwrap();
    wait_for_peer_count(&leader_rpc, 2).await;
    wait_for_sink(&isolated_rpc, winning_tip).await;
    let rollback = isolated_rpc.get_virtual_chain_from_block(losing_tip, false, None).await.unwrap();
    assert_eq!(rollback.removed_chain_block_hashes, [losing_tip, losing_block]);
    assert_eq!(rollback.added_chain_block_hashes, winning_chain);

    // Build on the reconciled DAG so the losing spend is checked again if
    // its block enters the merge set. The conflicting spend must stay spent.
    let final_tip = submit_native_block(&isolated_rpc, &miner, false).await;
    wait_for_sink(&leader_rpc, final_tip).await;
    wait_for_sink(&relay_rpc, final_tip).await;
    isolated_rpc.disconnect().await.unwrap();
    drop(isolated_rpc);
    isolated = isolated.restart(10);
    let isolated_rpc = isolated.start().await;
    assert!(isolated_rpc.get_connected_peer_info().await.unwrap().peer_info.is_empty());
    let reference = leader_rpc.get_block_dag_info().await.unwrap();
    for client in [&leader_rpc, &relay_rpc, &isolated_rpc] {
        wait_for_sink(client, final_tip).await;
        let dag = client.get_block_dag_info().await.unwrap();
        assert_eq!(dag.virtual_daa_score, reference.virtual_daa_score);
        assert_eq!(dag.pruning_point_hash, reference.pruning_point_hash);
        assert_eq!(settled_output(client, &miner, &winning_destination, input, winning_out).await, expected);
        assert!(client.get_utxos_by_addresses(vec![losing_destination.clone()]).await.unwrap().is_empty());
        assert!(client.get_mempool_entry(losing.id(), true, false).await.is_err());
        assert!(client.submit_transaction((&losing).into(), false).await.is_err());
    }
    println!(
        "phase6_native_signed_reorg anchor={anchor} losing={losing_out:?} winning={winning_out:?} removed={:?} added={:?} reopened_tip={final_tip}",
        rollback.removed_chain_block_hashes, rollback.added_chain_block_hashes
    );
    isolated_rpc.disconnect().await.unwrap();
    relay_rpc.disconnect().await.unwrap();
    leader_rpc.disconnect().await.unwrap();
    isolated.shutdown();
    relay.shutdown();
    leader.shutdown();
}

async fn verify_native_signed_settlements(settlement_blocks: usize, spends_per_block: usize) {
    kaspa_alloc::init_allocator_with_default_settings();
    const MATURITY: u64 = 2;
    const WARMUP_INTERVAL: Duration = Duration::from_secs(1);
    let temp = tempfile::tempdir().unwrap();
    let params = temp.path().join("native-signed-fee.json");
    let mut blockrate = SIMNET_PARAMS.blockrate.clone();
    blockrate.coinbase_maturity = MATURITY;
    std::fs::write(
        &params,
        serde_json::json!({"skip_proof_of_work": false, "shielded_coinbase": false, "blockrate": blockrate}).to_string(),
    )
    .unwrap();
    let args = Args {
        simnet: true,
        enable_unsynced_mining: true,
        unsafe_rpc: true,
        disable_upnp: true,
        disable_dns_seeding: true,
        outbound_target: 0,
        override_params_file: Some(params.to_string_lossy().into_owned()),
        utxoindex: true,
        ..Default::default()
    };
    let mut first = loopback_daemon(args.clone());
    let mut second = loopback_daemon(args.clone());
    let mut third = loopback_daemon(args);
    let first_client = first.start().await;
    let second_client = second.start().await;
    let third_client = third.start().await;
    let clients = [&first_client, &second_client, &third_client];
    let seed: ContextualNetAddress = format!("127.0.0.1:{}", first.p2p_port).parse().unwrap();
    second_client.add_peer(seed, true).await.unwrap();
    third_client.add_peer(seed, true).await.unwrap();
    tokio::time::timeout(Duration::from_secs(15), async {
        while first_client.get_connected_peer_info().await.unwrap().peer_info.len() != 2 {
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    })
    .await
    .expect("signed-fee peers did not connect");
    for client in clients {
        wait_for_sink(client, SIMNET_GENESIS.hash).await;
    }

    let key = secp256k1::Keypair::from_seckey_slice(secp256k1::SECP256K1, &[9; 32]).unwrap();
    let receiver = secp256k1::Keypair::from_seckey_slice(secp256k1::SECP256K1, &[12; 32]).unwrap();
    let miner = Address::new(first.network.into(), Version::PubKey, &key.x_only_public_key().0.serialize());
    let destination = Address::new(first.network.into(), Version::PubKey, &receiver.x_only_public_key().0.serialize());
    for _ in 0..MATURITY + 3 {
        let tip = submit_native_block(&first_client, &miner, false).await;
        for client in clients {
            wait_for_sink(client, tip).await;
        }
        // Establish a recent, synchronized sink at the cadence used by the
        // sustained native relay rehearsal.
        tokio::time::sleep(WARMUP_INTERVAL).await;
    }
    for client in clients {
        assert!(client.get_server_info().await.unwrap().is_synced, "transaction relay requires a recent sink");
    }

    let fee_amount = fee::calc_for_plain_standard_tx(1, 1);
    let batch_fee = fee_amount * u64::try_from(spends_per_block).unwrap();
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
    let mut settled_outputs = Vec::with_capacity(settlement_blocks * spends_per_block);
    let mut tip = first_client.get_block_dag_info().await.unwrap().sink;
    let workload_started = tokio::time::Instant::now();
    for wave in 1..=settlement_blocks {
        let inputs = tokio::time::timeout(Duration::from_secs(10), async {
            loop {
                let inputs = utils::fetch_spendable_utxos(&second_client, miner.clone(), MATURITY).await;
                if inputs.len() >= spends_per_block {
                    return inputs.into_iter().take(spends_per_block);
                }
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
        })
        .await
        .expect("fixture did not produce enough mature native coinbases");
        let mut spends = Vec::with_capacity(spends_per_block);
        for (input, entry) in inputs {
            assert!(!settled_outputs.iter().any(|(spent, _, _)| *spent == input));
            let output_amount = entry.amount.checked_sub(fee_amount).unwrap();
            let signed = signed_spend(input, entry.clone(), &destination, key, fee_amount);
            let conflict = signed_spend(input, entry, &destination, key, fee_amount + 1);
            assert_ne!(signed.id(), conflict.id());
            assert_eq!(second_client.submit_transaction((&signed).into(), false).await.unwrap(), signed.id());
            spends.push((input, output_amount, signed, conflict));
        }

        // Leave the chain idle until every signed spend has reached both hops.
        // Mining meanwhile could mask a missing idle inventory flush.
        for (node, client) in ["miner", "submitter", "follower"].into_iter().zip(clients) {
            for (_, _, signed, _) in &spends {
                let mempool = tokio::time::timeout(Duration::from_secs(15), async {
                    loop {
                        if let Ok(tx) = client.get_mempool_entry(signed.id(), false, false).await {
                            return tx;
                        }
                        tokio::time::sleep(Duration::from_millis(50)).await;
                    }
                })
                .await
                .unwrap_or_else(|_| panic!("wave {wave}: {node} did not receive signed spend {}", signed.id()));
                assert!(!mempool.is_orphan);
                assert_eq!(mempool.fee, fee_amount);
                assert_eq!(Transaction::try_from(mempool.transaction).unwrap().id(), signed.id());
            }
        }

        let template = first_client.get_block_template(miner.clone(), vec![]).await.unwrap().block;
        assert_eq!(template.transactions.len(), spends_per_block + 1);
        let included = template.transactions[1..].iter().cloned().map(|tx| Transaction::try_from(tx).unwrap()).collect::<Vec<_>>();
        for (_, _, signed, _) in &spends {
            let included = included.iter().find(|tx| tx.id() == signed.id()).expect("template omitted a signed spend");
            assert_eq!(included.inputs[0].signature_script, signed.inputs[0].signature_script);
        }
        let source_hash = submit_native_template(&first_client, template).await;
        for client in clients {
            wait_for_sink(client, source_hash).await;
        }

        // The child pays the selected parent's subsidy and validated fees.
        let source = first_client.get_block(source_hash, true).await.unwrap();
        let subsidy = coinbase.deserialize_coinbase_payload(&source.transactions[0].payload).unwrap().subsidy;
        assert!(subsidy > 0);
        tip = submit_native_block(&first_client, &miner, false).await;
        for client in clients {
            wait_for_sink(client, tip).await;
            let child = client.get_block(tip, true).await.unwrap();
            assert_eq!(child.transactions[0].outputs.iter().map(|output| output.value).sum::<u64>(), subsidy + batch_fee);
        }
        for (input, output_amount, signed, conflict) in spends {
            let output = TransactionOutpoint::new(signed.id(), 0);
            let expected = settled_output(&first_client, &miner, &destination, input, output).await;
            assert_eq!(expected.amount, output_amount);
            assert!(!expected.is_coinbase);
            for client in clients {
                assert_eq!(settled_output(client, &miner, &destination, input, output).await, expected);
            }
            assert!(third_client.submit_transaction((&conflict).into(), false).await.is_err());
            assert!(third_client.get_mempool_entry(conflict.id(), true, false).await.is_err());
            settled_outputs.push((input, output, expected));
        }
        println!("phase6_native_signed_wave wave={wave} spends={spends_per_block} fee={batch_fee} source={source_hash} tip={tip}");
    }
    let workload_elapsed = workload_started.elapsed();

    third_client.disconnect().await.unwrap();
    drop(third_client);
    let mut third = third.restart(10);
    let third_client = third.start().await;
    assert!(third_client.get_connected_peer_info().await.unwrap().peer_info.is_empty());
    wait_for_sink(&third_client, tip).await;
    for (input, output, expected) in &settled_outputs {
        assert_eq!(settled_output(&third_client, &miner, &destination, *input, *output).await, *expected);
    }
    println!(
        "phase6_native_signed_summary waves={settlement_blocks} spends={} native_workload_blocks={} total_fees={} elapsed_ms={} offline_reopened_tip={tip}",
        settled_outputs.len(),
        settlement_blocks * 2,
        fee_amount * u64::try_from(settled_outputs.len()).unwrap(),
        workload_elapsed.as_millis()
    );
    first_client.disconnect().await.unwrap();
    second_client.disconnect().await.unwrap();
    third_client.disconnect().await.unwrap();
    third.shutdown();
    second.shutdown();
    first.shutdown();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 1)]
async fn authority_integration_native_pow_rejects_invalid_nonce_and_relays_valid_blocks() {
    kaspa_alloc::init_allocator_with_default_settings();
    let temp = tempfile::tempdir().unwrap();
    let params = temp.path().join("native-pow.json");
    std::fs::write(&params, r#"{"skip_proof_of_work": false, "shielded_coinbase": false}"#).unwrap();
    let args = native_simnet_args(&params);
    let mut first = Daemon::new_random_with_args(args.clone(), 10);
    let mut second = Daemon::new_random_with_args(args, 10);
    let first_client = first.start().await;
    let second_client = second.start().await;
    let miner = Address::new(first.network.into(), Version::PubKey, &[0; 32]);
    connect(&first, &second_client).await;

    let first_hash = submit_native_block(&first_client, &miner, true).await;
    wait_for_sink(&second_client, first_hash).await;
    let second_hash = submit_native_block(&second_client, &miner, false).await;
    assert_ne!(first_hash, second_hash);
    wait_for_sink(&first_client, second_hash).await;

    first_client.disconnect().await.unwrap();
    second_client.disconnect().await.unwrap();
    first.shutdown();
    second.shutdown();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 1)]
async fn authority_integration_native_pow_reopens_after_difficulty_retarget() {
    kaspa_alloc::init_allocator_with_default_settings();
    const WINDOW: u64 = 8;
    let temp = tempfile::tempdir().unwrap();
    let params = temp.path().join("native-pow-retarget.json");
    let mut blockrate = SIMNET_PARAMS.blockrate.clone();
    blockrate.difficulty_sample_rate = 1;
    let target_interval = blockrate.target_time_per_block;
    let fast_interval = target_interval * 3 / 4;
    let profile = serde_json::json!({
        "skip_proof_of_work": false,
        "shielded_coinbase": false,
        "difficulty_window_size": WINDOW,
        "min_difficulty_window_size": WINDOW,
        "blockrate": blockrate
    });
    std::fs::write(&params, serde_json::to_vec(&profile).unwrap()).unwrap();

    let args = native_simnet_args(&params);
    let mut first = Daemon::new_random_with_args(args.clone(), 10);
    let mut second = Daemon::new_random_with_args(args, 10);
    let first_client = first.start().await;
    let second_client = second.start().await;
    let miner = Address::new(first.network.into(), Version::PubKey, &[0; 32]);
    connect(&first, &second_client).await;

    let genesis = &SIMNET_PARAMS.genesis;
    assert_eq!(first_client.get_block_dag_info().await.unwrap().sink, genesis.hash);
    assert_eq!(second_client.get_block_dag_info().await.unwrap().sink, genesis.hash);
    let first_template = first_client.get_block_template(miner.clone(), vec![]).await.unwrap().block;
    // Keep the whole deterministic sequence behind wall-clock time and above genesis.
    let start = first_template.header.timestamp.checked_sub(10_000).unwrap();
    assert!(start > genesis.timestamp);
    for index in 0..WINDOW {
        let mut block = first_client.get_block_template(miner.clone(), vec![]).await.unwrap().block;
        assert_eq!(block.header.bits, genesis.bits, "retargeted before the window filled");
        block.header.timestamp = start + index * fast_interval;
        let hash = solve_native_block(&mut block);
        submit_solved_block(&first_client, block, hash).await;
        wait_for_sink(&second_client, hash).await;
    }

    let previous = first_client.get_block_dag_info().await.unwrap().sink;
    let mut retargeted = first_client.get_block_template(miner.clone(), vec![]).await.unwrap().block;
    let peer_template = second_client.get_block_template(miner.clone(), vec![]).await.unwrap().block;
    let old_target = Uint256::from_compact_target_bits(genesis.bits);
    // The first full sampled window has identical old targets and evenly spaced timestamps.
    let expected_target = Uint256::try_from(Uint320::from(old_target) * fast_interval / target_interval).unwrap();
    let expected_bits = expected_target.compact_target_bits();
    assert_ne!(expected_bits, genesis.bits);
    assert_eq!(retargeted.header.bits, expected_bits);
    assert_eq!(peer_template.header.bits, expected_bits);
    assert_eq!(peer_template.header.daa_score, retargeted.header.daa_score);

    retargeted.header.timestamp = start + WINDOW * fast_interval;
    let mut stale = retargeted.clone();
    stale.header.bits = genesis.bits;
    let stale_hash = solve_native_block(&mut stale);
    let rejected = first_client.submit_block(stale, false).await.unwrap();
    assert_eq!(rejected.report, SubmitBlockReport::Reject(SubmitBlockRejectReason::BlockInvalid));
    assert!(
        rejected
            .reject_detail
            .contains(&format!("block {stale_hash} difficulty of {} is not the expected value of {expected_bits}", genesis.bits)),
        "{}",
        rejected.reject_detail
    );
    assert_eq!(first_client.get_block_dag_info().await.unwrap().sink, previous);

    let valid_hash = solve_native_block(&mut retargeted);
    submit_solved_block(&first_client, retargeted, valid_hash).await;
    wait_for_sink(&second_client, valid_hash).await;
    assert_eq!(second_client.get_block(valid_hash, false).await.unwrap().header.bits, expected_bits);

    // The next rolling window drops its oldest block, then excludes the
    // oldest timestamp from the average. Six old targets and the decoded
    // first retarget remain.
    let first_retarget = Uint256::from_compact_target_bits(expected_bits);
    let average_target = (Uint320::from(old_target) * (WINDOW - 2) + Uint320::from(first_retarget)) / (WINDOW - 1);
    let next_bits = Uint256::try_from(average_target * fast_interval / target_interval).unwrap().compact_target_bits();
    assert_ne!(next_bits, expected_bits);
    let observed = first_client.get_block_template(miner.clone(), vec![]).await.unwrap().block.header;
    assert_eq!(observed.bits, next_bits);

    second_client.disconnect().await.unwrap();
    drop(second_client);
    second = second.restart(10);
    let second_client = second.start().await;
    assert!(second_client.get_connected_peer_info().await.unwrap().peer_info.is_empty());
    assert_eq!(second_client.get_block_dag_info().await.unwrap().sink, valid_hash);
    assert_eq!(second_client.get_block(valid_hash, false).await.unwrap().header.bits, expected_bits);

    let mut next = second_client.get_block_template(miner, vec![]).await.unwrap().block;
    assert_eq!(next.header.parents_by_level[0], [valid_hash]);
    assert_eq!(next.header.bits, next_bits);
    assert_eq!(next.header.daa_score, observed.daa_score);
    next.header.timestamp = start + (WINDOW + 1) * fast_interval;
    let returned = solve_native_block(&mut next);

    connect(&first, &second_client).await;
    submit_solved_block(&second_client, next, returned).await;
    wait_for_sink(&first_client, returned).await;
    assert_eq!(first_client.get_block(returned, false).await.unwrap().header.bits, next_bits);

    first_client.disconnect().await.unwrap();
    second_client.disconnect().await.unwrap();
    first.shutdown();
    second.shutdown();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 1)]
async fn authority_integration_native_pow_reverses_adjustment_after_reopen() {
    kaspa_alloc::init_allocator_with_default_settings();
    const WINDOW: usize = 8;
    const FAST_BLOCKS: usize = WINDOW + 2;
    let directory = tempfile::tempdir().unwrap();
    let params = directory.path().join("native-pow-rate-reversal.json");
    let mut blockrate = SIMNET_PARAMS.blockrate.clone();
    blockrate.difficulty_sample_rate = 1;
    let target_interval = blockrate.target_time_per_block;
    let fast_interval = target_interval * 3 / 4;
    let slow_interval = target_interval * 5 / 4;
    let profile = serde_json::json!({
        "skip_proof_of_work": false,
        "shielded_coinbase": false,
        "difficulty_window_size": WINDOW,
        "min_difficulty_window_size": WINDOW,
        "blockrate": blockrate
    });
    std::fs::write(&params, serde_json::to_vec(&profile).unwrap()).unwrap();

    let args = native_simnet_args(&params);
    let mut first = loopback_daemon(args.clone());
    let mut second = loopback_daemon(args);
    let first_client = first.start().await;
    let mut second_client = second.start().await;
    let miner = Address::new(first.network.into(), Version::PubKey, &[0; 32]);
    connect(&first, &second_client).await;

    let genesis = &SIMNET_PARAMS.genesis;
    let template = first_client.get_block_template(miner.clone(), vec![]).await.unwrap().block;
    let mut timestamp = template.header.timestamp.checked_sub(10_000).unwrap();
    assert!(timestamp > genesis.timestamp);
    let mut previous = genesis.hash;
    let mut samples: Vec<(u64, u32)> = Vec::new();

    for index in 0..FAST_BLOCKS + WINDOW + 1 {
        let expected_bits = if index < WINDOW {
            genesis.bits
        } else {
            // This fixture is linear, every block is sampled, and all timestamps are increasing.
            // The timestamps span the full window, but the oldest sample is omitted from the target average.
            let window = &samples[index - WINDOW..];
            let span = window[WINDOW - 1].0 - window[0].0;
            let total: Uint320 = window[1..].iter().map(|(_, bits)| Uint320::from(Uint256::from_compact_target_bits(*bits))).sum();
            let count = (WINDOW - 1) as u64;
            let target = (total / count) * span / (target_interval * count);
            Uint256::try_from(target.min(Uint320::from(SIMNET_PARAMS.max_difficulty_target))).unwrap().compact_target_bits()
        };

        if index == FAST_BLOCKS {
            second_client.disconnect().await.unwrap();
            drop(second_client);
            second = second.restart(10);
            second_client = second.start().await;
            assert!(second_client.get_connected_peer_info().await.unwrap().peer_info.is_empty());
            assert_eq!(second_client.get_block_dag_info().await.unwrap().sink, previous);
            let reopened = second_client.get_block_template(miner.clone(), vec![]).await.unwrap().block;
            assert_eq!(reopened.header.bits, expected_bits);
            connect(&first, &second_client).await;
        }

        let mut block = first_client.get_block_template(miner.clone(), vec![]).await.unwrap().block;
        let peer = second_client.get_block_template(miner.clone(), vec![]).await.unwrap().block;
        assert_eq!(block.header.parents_by_level[0], [previous]);
        assert_eq!(peer.header.parents_by_level[0], [previous]);
        assert_eq!(block.header.bits, expected_bits, "incorrect target at sample {index}");
        assert_eq!(peer.header.bits, expected_bits, "peer disagreed at sample {index}");
        assert_eq!(peer.header.daa_score, block.header.daa_score);
        if index > 0 {
            timestamp += if index < FAST_BLOCKS { fast_interval } else { slow_interval };
        }
        block.header.timestamp = timestamp;
        let hash = solve_native_block(&mut block);
        submit_solved_block(&first_client, block, hash).await;
        wait_for_sink(&second_client, hash).await;
        assert_eq!(second_client.get_block(hash, false).await.unwrap().header.bits, expected_bits);
        samples.push((timestamp, expected_bits));
        previous = hash;
    }

    let genesis_target = Uint256::from_compact_target_bits(genesis.bits);
    let fast_target = Uint256::from_compact_target_bits(samples[FAST_BLOCKS - 1].1);
    let last_target = Uint256::from_compact_target_bits(samples.last().unwrap().1);
    assert!(fast_target < genesis_target, "the faster window must increase work difficulty");
    assert!(last_target > fast_target, "the slower window must decrease work difficulty");
    first_client.disconnect().await.unwrap();
    second_client.disconnect().await.unwrap();
    first.shutdown();
    second.shutdown();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "dedicated signed native difficulty transition gate"]
async fn phase6_native_signed_spends_settle_across_difficulty_transitions() {
    use kaspa_consensus_core::config::params::BlockrateParams;
    use tokio::time::{Instant, sleep_until};

    kaspa_alloc::init_allocator_with_default_settings();
    const WINDOW: usize = 8;
    const FAST_BLOCKS: usize = WINDOW + 2;
    const LAST_SIGNED: usize = FAST_BLOCKS + WINDOW;
    const MATURITY: u64 = 2;
    const MIN_START_GAP: Duration = Duration::from_millis(200);
    let directory = tempfile::tempdir().unwrap();
    let profile = directory.path().join("native-signed-retarget.json");
    let mut blockrate = BlockrateParams::new::<5>();
    blockrate.difficulty_sample_rate = 1;
    blockrate.coinbase_maturity = MATURITY;
    let target_interval = blockrate.target_time_per_block;
    // The RPC sync rule allows only a quarter of this shortened DAA window
    // as sink age. Keep the hardening phase close to the wall-clock floor and
    // pace the easing phase at its longer header interval.
    let fast_interval = target_interval * 39 / 40;
    let slow_interval = target_interval * 5 / 4;
    let overrides = serde_json::json!({
        "skip_proof_of_work": false,
        "shielded_coinbase": false,
        "difficulty_window_size": WINDOW,
        "min_difficulty_window_size": WINDOW,
        "blockrate": blockrate,
    });
    std::fs::write(&profile, serde_json::to_vec(&overrides).unwrap()).unwrap();

    let args = Args { utxoindex: true, ..native_simnet_args(&profile) };
    let mut leader = loopback_daemon(args.clone());
    let mut first = loopback_daemon(args.clone());
    let mut second = loopback_daemon(args);
    let leader_rpc = leader.start().await;
    let first_rpc = first.start().await;
    let second_rpc = second.start().await;
    let nodes = [&leader_rpc, &first_rpc, &second_rpc];
    connect(&leader, &first_rpc).await;
    connect(&leader, &second_rpc).await;
    wait_for_peer_count(&leader_rpc, 2).await;

    let key = secp256k1::Keypair::from_seckey_slice(secp256k1::SECP256K1, &[9; 32]).unwrap();
    let recipient = secp256k1::Keypair::from_seckey_slice(secp256k1::SECP256K1, &[12; 32]).unwrap();
    let miner = Address::new(leader.network.into(), Version::PubKey, &key.x_only_public_key().0.serialize());
    let destination = Address::new(leader.network.into(), Version::PubKey, &recipient.x_only_public_key().0.serialize());
    let fee = fee::calc_for_plain_standard_tx(1, 1);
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
    let genesis = &params.genesis;
    let mut timestamp = genesis.timestamp;
    let mut previous = genesis.hash;
    let mut samples: Vec<(u64, u32)> = Vec::new();
    let mut hashes = Vec::new();
    let mut funding = Vec::new();
    let mut spends = Vec::new();
    let mut last_signed_subsidy = None;
    let mut previous_start = None;

    for index in 0..=LAST_SIGNED + 1 {
        let expected_bits = if index < WINDOW {
            genesis.bits
        } else {
            // Linear ancestry with every header sampled. The oldest sample
            // contributes to the time span, but not the average target.
            let window = &samples[index - WINDOW..index];
            let span = window[WINDOW - 1].0 - window[0].0;
            let total: Uint320 = window[1..].iter().map(|(_, bits)| Uint320::from(Uint256::from_compact_target_bits(*bits))).sum();
            let count = (WINDOW - 1) as u64;
            let target = (total / count) * span / (target_interval * count);
            Uint256::try_from(target.min(Uint320::from(params.max_difficulty_target))).unwrap().compact_target_bits()
        };

        if index == WINDOW {
            funding = utils::fetch_spendable_utxos(&leader_rpc, miner.clone(), MATURITY)
                .await
                .into_iter()
                .filter(|(_, entry)| entry.is_coinbase)
                .take(4)
                .collect();
            assert_eq!(funding.len(), 4);
        }
        let signed = if [WINDOW, FAST_BLOCKS - 1, FAST_BLOCKS, LAST_SIGNED].contains(&index) {
            assert!(
                leader_rpc.get_server_info().await.unwrap().is_synced,
                "signed submission requires a recent sink at sample {index}, previous timestamp {timestamp}"
            );
            let (input, entry) = funding.pop().unwrap();
            let tx = signed_spend(input, entry, &destination, key, fee);
            assert_eq!(leader_rpc.submit_transaction((&tx).into(), false).await.unwrap(), tx.id());
            let entry = leader_rpc.get_mempool_entry(tx.id(), false, false).await.unwrap();
            assert!(!entry.is_orphan);
            assert_eq!(entry.fee, fee);
            Some((input, tx))
        } else {
            None
        };

        let header_interval = if index < FAST_BLOCKS { fast_interval } else { slow_interval };
        let start_gap = MIN_START_GAP.max(Duration::from_millis(header_interval));
        if let Some(start) = previous_start {
            sleep_until(start + start_gap).await;
        }
        let started = Instant::now();
        if let Some(start) = previous_start {
            assert!(started.duration_since(start) >= MIN_START_GAP);
        }
        previous_start = Some(started);
        let mut block = leader_rpc.get_block_template(miner.clone(), vec![]).await.unwrap().block;
        assert_eq!(block.header.parents_by_level[0], [previous]);
        assert_eq!(block.header.bits, expected_bits, "incorrect target at sample {index}");
        if let Some(subsidy) = last_signed_subsidy.take() {
            assert_eq!(block.transactions[0].outputs.iter().map(|output| output.value).sum::<u64>(), subsidy + fee);
        }
        if let Some((input, tx)) = signed {
            assert_eq!(block.transactions.len(), 2);
            let included = Transaction::try_from(block.transactions[1].clone()).unwrap();
            assert_eq!(included.id(), tx.id());
            assert_eq!(included.inputs[0].signature_script, tx.inputs[0].signature_script);
            last_signed_subsidy = Some(coinbase.deserialize_coinbase_payload(&block.transactions[0].payload).unwrap().subsidy);
            spends.push((input, TransactionOutpoint::new(tx.id(), 0), tx.outputs[0].value));
        } else {
            assert_eq!(block.transactions.len(), 1);
        }
        if index == 0 {
            timestamp = block.header.timestamp;
            assert!(timestamp > genesis.timestamp);
        } else {
            timestamp += header_interval;
        }
        block.header.timestamp = timestamp;
        let hash = solve_native_block(&mut block);
        submit_solved_block(&leader_rpc, block, hash).await;
        for node in [&first_rpc, &second_rpc] {
            wait_for_sink(node, hash).await;
            let accepted = node.get_block(hash, false).await.unwrap();
            assert_eq!(accepted.header.bits, expected_bits);
            assert_eq!(accepted.header.timestamp, timestamp);
        }
        samples.push((timestamp, expected_bits));
        hashes.push(hash);
        previous = hash;
    }

    let fast_target = Uint256::from_compact_target_bits(samples[FAST_BLOCKS - 1].1);
    let eased_target = Uint256::from_compact_target_bits(samples[LAST_SIGNED].1);
    assert!(fast_target < Uint256::from_compact_target_bits(genesis.bits));
    assert!(eased_target > fast_target, "the slower header window must ease difficulty");
    assert_eq!(spends.len(), 4);
    assert!(funding.is_empty() && last_signed_subsidy.is_none());
    let reference = leader_rpc.get_block_dag_info().await.unwrap();
    for node in nodes {
        let dag = node.get_block_dag_info().await.unwrap();
        assert_eq!(dag.virtual_daa_score, reference.virtual_daa_score);
        assert_eq!(dag.pruning_point_hash, reference.pruning_point_hash);
        let chain = node.get_virtual_chain_from_block(genesis.hash, false, None).await.unwrap();
        assert!(chain.removed_chain_block_hashes.is_empty());
        assert_eq!(chain.added_chain_block_hashes, hashes);
        for &(input, output, amount) in &spends {
            let settled = settled_output(node, &miner, &destination, input, output).await;
            assert_eq!(settled.amount, amount);
            assert!(!settled.is_coinbase);
        }
        assert!(node.get_mempool_entries(false, false).await.unwrap().is_empty());
        node.disconnect().await.unwrap();
    }
    println!(
        "phase6_native_mixed_retarget blocks={} settled={} genesis_bits={:08x} hard_bits={:08x} eased_bits={:08x} mining_start_floor_ms={} tip={previous}",
        hashes.len(),
        spends.len(),
        genesis.bits,
        samples[FAST_BLOCKS - 1].1,
        samples[LAST_SIGNED].1,
        MIN_START_GAP.as_millis(),
    );
    second.shutdown();
    first.shutdown();
    leader.shutdown();
}

fn loopback_daemon(mut args: Args) -> Daemon {
    Daemon::fill_args_with_random_ports(&mut args);
    let loopback = |address: ContextualNetAddress| ContextualNetAddress::loopback().with_port(address.normalize(0).port);
    args.listen = args.listen.map(loopback);
    args.rpclisten = args.rpclisten.map(loopback);
    let Some(WrpcNetAddress::Custom(borsh)) = args.rpclisten_borsh else {
        panic!("the daemon fixture must allocate a Borsh RPC port");
    };
    args.rpclisten_borsh = Some(WrpcNetAddress::Custom(loopback(borsh)));
    args.rpclisten_json = None;
    Daemon::with_manager(Arc::new(ClientManager::new(args)), 10)
}

async fn wait_for_peer_count(client: &GrpcClient, expected: usize) {
    tokio::time::timeout(Duration::from_secs(15), async {
        while client.get_connected_peer_info().await.unwrap().peer_info.len() != expected {
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    })
    .await
    .unwrap_or_else(|_| panic!("node did not reach {expected} connected peers"));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 1)]
async fn authority_integration_native_pow_competing_branches_rejoin() {
    kaspa_alloc::init_allocator_with_default_settings();
    let temp = tempfile::tempdir().unwrap();
    let params = temp.path().join("native-pow-partition.json");
    std::fs::write(&params, r#"{"skip_proof_of_work": false, "shielded_coinbase": false}"#).unwrap();
    let args = native_simnet_args(&params);
    let mut first = loopback_daemon(args.clone());
    let mut second = loopback_daemon(args.clone());
    let mut isolated = loopback_daemon(args);
    let first_client = first.start().await;
    let second_client = second.start().await;
    let isolated_client = isolated.start().await;
    let miner = Address::new(first.network.into(), Version::PubKey, &[0; 32]);
    let isolated_miner = Address::new(isolated.network.into(), Version::PubKey, &[1; 32]);
    let first_address = format!("127.0.0.1:{}", first.p2p_port).try_into().unwrap();

    connect(&first, &second_client).await;
    // Only the isolated node can request this connection. A temporary request allows it to close the link.
    isolated_client.add_peer(first_address, false).await.unwrap();
    wait_for_peer_count(&first_client, 2).await;
    wait_for_peer_count(&isolated_client, 1).await;
    let common = submit_native_block(&first_client, &miner, false).await;
    wait_for_sink(&second_client, common).await;
    wait_for_sink(&isolated_client, common).await;

    let loopback_ip = "127.0.0.1".parse().unwrap();
    isolated_client.ban(loopback_ip).await.unwrap();
    wait_for_peer_count(&isolated_client, 0).await;
    wait_for_peer_count(&first_client, 1).await;
    let isolated_tip = submit_native_block(&isolated_client, &isolated_miner, false).await;
    let mut connected_branch = Vec::new();
    for _ in 0..4 {
        let block = submit_native_block(&first_client, &miner, false).await;
        wait_for_sink(&second_client, block).await;
        connected_branch.push(block);
    }
    let connected_tip = *connected_branch.last().unwrap();
    assert_eq!(isolated_client.get_block_dag_info().await.unwrap().sink, isolated_tip);
    assert!(isolated_client.get_block(connected_tip, false).await.is_err());
    assert!(first_client.get_block(isolated_tip, false).await.is_err());

    isolated_client.unban(loopback_ip).await.unwrap();
    isolated_client.add_peer(first_address, false).await.unwrap();
    wait_for_peer_count(&first_client, 2).await;
    wait_for_sink(&isolated_client, connected_tip).await;
    let rollback = isolated_client.get_virtual_chain_from_block(isolated_tip, false, None).await.unwrap();
    assert_eq!(rollback.removed_chain_block_hashes, [isolated_tip]);
    assert_eq!(rollback.added_chain_block_hashes, connected_branch);

    let recovered_tip = submit_native_block(&isolated_client, &isolated_miner, false).await;
    let recovered = isolated_client.get_block_dag_info().await.unwrap();
    for client in [&first_client, &second_client] {
        wait_for_sink(client, recovered_tip).await;
        let dag = client.get_block_dag_info().await.unwrap();
        assert_eq!(dag.virtual_parent_hashes, recovered.virtual_parent_hashes);
        assert_eq!(dag.virtual_daa_score, recovered.virtual_daa_score);
        assert_eq!(dag.pruning_point_hash, recovered.pruning_point_hash);
    }

    first_client.disconnect().await.unwrap();
    second_client.disconnect().await.unwrap();
    isolated_client.disconnect().await.unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 1)]
async fn authority_integration_native_pow_reorgs_between_retargeted_branches() {
    kaspa_alloc::init_allocator_with_default_settings();
    let directory = tempfile::tempdir().unwrap();
    let params = directory.path().join("native-pow-retarget-fork.json");
    let mut blockrate = SIMNET_PARAMS.blockrate.clone();
    blockrate.difficulty_sample_rate = 1;
    let interval = blockrate.target_time_per_block;
    let fast_interval = interval * 3 / 4;
    let slow_interval = interval * 7 / 8;
    let profile = serde_json::json!({
        "skip_proof_of_work": false,
        "shielded_coinbase": false,
        "difficulty_window_size": 8,
        "min_difficulty_window_size": 8,
        "blockrate": blockrate
    });
    std::fs::write(&params, serde_json::to_vec(&profile).unwrap()).unwrap();

    let args = native_simnet_args(&params);
    let mut leader = loopback_daemon(args.clone());
    let mut follower = loopback_daemon(args);
    let leader_rpc = leader.start().await;
    let mut follower_rpc = follower.start().await;
    let leader_reward = Address::new(leader.network.into(), Version::PubKey, &[0; 32]);
    let follower_reward = Address::new(follower.network.into(), Version::PubKey, &[1; 32]);
    let leader_address = format!("127.0.0.1:{}", leader.p2p_port).try_into().unwrap();
    follower_rpc.add_peer(leader_address, false).await.unwrap();
    wait_for_peer_count(&leader_rpc, 1).await;

    let initial_template = leader_rpc.get_block_template(leader_reward.clone(), vec![]).await.unwrap().block;
    let common_time = initial_template.header.timestamp.checked_sub(40 * interval).unwrap();
    assert!(common_time > SIMNET_PARAMS.genesis.timestamp);
    let common = submit_native_block_at(&leader_rpc, &leader_reward, common_time).await;
    wait_for_sink(&follower_rpc, common).await;

    let loopback_ip = "127.0.0.1".parse().unwrap();
    follower_rpc.ban(loopback_ip).await.unwrap();
    wait_for_peer_count(&follower_rpc, 0).await;
    wait_for_peer_count(&leader_rpc, 0).await;

    let mut winning_history = Vec::with_capacity(18);
    for index in 1..=18 {
        winning_history.push(submit_native_block_at(&leader_rpc, &leader_reward, common_time + index * fast_interval).await);
    }
    let mut former_history = Vec::with_capacity(12);
    for index in 1..=12 {
        former_history.push(submit_native_block_at(&follower_rpc, &follower_reward, common_time + index * slow_interval).await);
    }
    let winning_tip = *winning_history.last().unwrap();
    let old_tip = *former_history.last().unwrap();
    let winning_header = leader_rpc.get_block(winning_tip, false).await.unwrap().header;
    let old_header = follower_rpc.get_block(old_tip, false).await.unwrap().header;
    let target = |bits| Uint256::from_compact_target_bits(bits);
    assert!(target(winning_header.bits) < target(old_header.bits));
    assert!(target(old_header.bits) < target(SIMNET_PARAMS.genesis.bits));
    assert!(winning_header.blue_work > old_header.blue_work);
    assert!(leader_rpc.get_block(old_tip, false).await.is_err());
    assert!(follower_rpc.get_block(winning_tip, false).await.is_err());

    follower_rpc.unban(loopback_ip).await.unwrap();
    follower_rpc.add_peer(leader_address, false).await.unwrap();
    wait_for_peer_count(&follower_rpc, 1).await;
    wait_for_sink(&follower_rpc, winning_tip).await;
    let rollback = follower_rpc.get_virtual_chain_from_block(old_tip, false, None).await.unwrap();
    former_history.reverse();
    assert_eq!(rollback.removed_chain_block_hashes, former_history);
    assert_eq!(rollback.added_chain_block_hashes, winning_history);
    assert_eq!(follower_rpc.get_block(winning_tip, false).await.unwrap().header.bits, winning_header.bits);

    // Mine a common descendant before checking the next target. During rejoin
    // the nodes may temporarily know a different set of side tips.
    let merged_tip = submit_native_block_at(&follower_rpc, &follower_reward, common_time + 24 * interval).await;
    wait_for_sink(&leader_rpc, merged_tip).await;
    let leader_next = leader_rpc.get_block_template(leader_reward, vec![]).await.unwrap().block.header;
    let follower_next = follower_rpc.get_block_template(follower_reward.clone(), vec![]).await.unwrap().block.header;
    assert_eq!(leader_next.bits, follower_next.bits);
    assert_eq!(leader_next.daa_score, follower_next.daa_score);
    assert_eq!(leader_next.parents_by_level[0], [merged_tip]);
    assert_eq!(follower_next.parents_by_level[0], [merged_tip]);

    follower_rpc.disconnect().await.unwrap();
    drop(follower_rpc);
    follower = follower.restart(10);
    follower_rpc = follower.start().await;
    wait_for_peer_count(&follower_rpc, 0).await;
    assert_eq!(follower_rpc.get_block_dag_info().await.unwrap().sink, merged_tip);
    let reopened_next = follower_rpc.get_block_template(follower_reward, vec![]).await.unwrap().block.header;
    assert_eq!(leader_next.bits, reopened_next.bits);
    assert_eq!(leader_next.daa_score, reopened_next.daa_score);
    assert_eq!(reopened_next.parents_by_level[0], [merged_tip]);
    eprintln!(
        "native retarget fork: old_bits={:#010x} winning_bits={:#010x} reopened_next_bits={:#010x} removed={} added={}",
        old_header.bits,
        winning_header.bits,
        reopened_next.bits,
        rollback.removed_chain_block_hashes.len(),
        rollback.added_chain_block_hashes.len()
    );

    leader_rpc.disconnect().await.unwrap();
    follower_rpc.disconnect().await.unwrap();
    leader.shutdown();
    follower.shutdown();
}
