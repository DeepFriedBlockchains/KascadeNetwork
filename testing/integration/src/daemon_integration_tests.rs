use crate::common::{
    client::ListeningClient,
    client_notify::ChannelNotify,
    daemon::Daemon,
    fee,
    utils::{fetch_spendable_utxos, mine_block, wait_for},
};
use kaspa_addresses::Address;
use kaspa_alloc::init_allocator_with_default_settings;
use kaspa_consensus::params::{Params, SIMNET_GENESIS, SIMNET_PARAMS};
use kaspa_consensus_core::{
    config::params::OverrideParams,
    constants::{TX_VERSION, TX_VERSION_TOCCATA},
    header::Header,
    mass::ComputeBudget,
    sign::{sign, sign_with_multiple_v2},
    subnets::{SUBNETWORK_ID_NATIVE, SubnetworkId},
    tx::{MutableTransaction, Transaction, TransactionInput, TransactionOutpoint, TransactionOutput, UtxoEntry},
};
use kaspa_consensusmanager::ConsensusManager;
use kaspa_core::{task::runtime::AsyncRuntime, trace};
use kaspa_grpc_client::GrpcClient;
use kaspa_hashes::Hash;
use kaspa_notify::{
    events::EventType,
    scope::{BlockAddedScope, UtxosChangedScope, VirtualDaaScoreChangedScope},
};
use kaspa_rpc_core::{Notification, RpcTransaction, RpcTransactionId, api::rpc::RpcApi};
use kaspa_txscript::{
    opcodes::codes, pay_to_address_script, pay_to_script_hash_script, pay_to_script_hash_signature_script,
    script_builder::ScriptBuilder,
};
use kaspad_lib::{args::Args, daemon::Runtime as KaspadRuntime};
use rand::thread_rng;
use serde_json;
use std::{fs, path::PathBuf, sync::Arc, time::Duration};

fn load_override_params(path: &PathBuf) -> Params {
    let override_params_json = fs::read_to_string(path).unwrap();
    let override_params: OverrideParams = serde_json::from_str(&override_params_json).unwrap();
    SIMNET_PARAMS.override_params(override_params)
}

async fn walk_parent_chain(client: &GrpcClient, mut hash: Hash, steps: u64) -> Hash {
    for _ in 0..steps {
        let block = client.get_block(hash, false).await.unwrap();
        let Some(parent) = block.header.direct_parents().first() else {
            break;
        };
        hash = *parent;
    }
    hash
}

async fn is_ancestor_in_selected_parent_chain(client: &GrpcClient, mut descendant: Hash, target: Hash) -> bool {
    loop {
        if descendant == target {
            return true;
        }
        let block = client.get_block(descendant, false).await.unwrap();
        let Some(parent) = block.header.direct_parents().first() else {
            return false;
        };
        descendant = *parent;
    }
}

// Ignored since it might fail to initialize the logger if another test already initialized it. Run it specifically with `cargo test --release --package kaspa-testing-integration --lib -- daemon_integration_tests::daemon_toccata_activation_log_file_test --ignored`
#[ignore]
#[tokio::test(flavor = "multi_thread", worker_threads = 1)]
async fn daemon_toccata_activation_log_file_test() {
    init_allocator_with_default_settings();

    let test_dir = tempfile::tempdir().unwrap();
    let log_dir = test_dir.path().join("logs");
    let params_path = test_dir.path().join("params.json");
    fs::create_dir_all(&log_dir).unwrap();
    fs::write(&params_path, r#"{"skip_proof_of_work":true,"toccata_activation":1}"#).unwrap();

    let args = Args {
        simnet: true,
        unsafe_rpc: true,
        enable_unsynced_mining: true,
        disable_upnp: true,
        disable_dns_seeding: true,
        outbound_target: 0,
        logdir: Some(log_dir.to_string_lossy().to_string()),
        override_params_file: Some(params_path.to_string_lossy().to_string()),
        ..Default::default()
    };

    let _runtime = KaspadRuntime::from_args(&args);
    let mut kaspad = Daemon::new_random_with_args(args, 10);
    let rpc_client = kaspad.start().await;
    let log_path = log_dir.join("rusty-kaspa.log");

    let initial_log = fs::read_to_string(&log_path).unwrap_or_default();
    assert!(!initial_log.contains("[Toccata] Activated for"), "Toccata activation logs were emitted before activation");

    let miner_address = Address::new(kaspad.network.into(), kaspa_addresses::Version::PubKey, &[0; 32]);
    for target_daa_score in 1..=2 {
        let template = rpc_client.get_block_template(miner_address.clone(), vec![]).await.unwrap();
        rpc_client.submit_block(template.block, false).await.unwrap();

        let activation_check_client = rpc_client.clone();
        wait_for(
            50,
            100,
            move || {
                let client = activation_check_client.clone();
                Box::pin(async move { client.get_server_info().await.unwrap().virtual_daa_score >= target_daa_score })
            },
            "daemon did not reach Toccata activation",
        )
        .await;
    }

    rpc_client.disconnect().await.unwrap();
    drop(rpc_client);
    kaspad.shutdown();

    let log = fs::read_to_string(&log_path).unwrap();
    let header_log_count = log.matches("[Toccata] Activated for header in context validation").count();
    assert_eq!(header_log_count, 1, "Toccata activation log for header in context validation should be emitted exactly once");
    let virtual_state_log_count = log.matches("[Toccata] Activated for virtual state processing rules").count();
    assert_eq!(virtual_state_log_count, 1, "Toccata activation log for virtual state processing rules should be emitted exactly once");
    assert_eq!(
        log.matches("TOCCATA").count(),
        virtual_state_log_count,
        "Toccata ASCII art should only be emitted by the virtual state logger"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 1)]
async fn daemon_sanity_test() {
    init_allocator_with_default_settings();
    kaspa_core::log::try_init_logger("INFO");

    // let total_fd_limit =  kaspa_utils::fd_budget::get_limit() / 2 - 128;
    let total_fd_limit = 10;
    let mut kaspad1 = Daemon::new_random(total_fd_limit);
    let rpc_client1 = kaspad1.start().await;
    assert!(rpc_client1.handle_message_id() && rpc_client1.handle_stop_notify(), "the client failed to collect server features");

    let mut kaspad2 = Daemon::new_random(total_fd_limit);
    let rpc_client2 = kaspad2.start().await;
    assert!(rpc_client2.handle_message_id() && rpc_client2.handle_stop_notify(), "the client failed to collect server features");

    tokio::time::sleep(Duration::from_secs(1)).await;
    rpc_client1.disconnect().await.unwrap();
    drop(rpc_client1);
    kaspad1.shutdown();

    rpc_client2.disconnect().await.unwrap();
    drop(rpc_client2);
    kaspad2.shutdown();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 1)]
async fn daemon_mining_test() {
    init_allocator_with_default_settings();
    kaspa_core::log::try_init_logger("INFO");

    let args = Args {
        simnet: true,
        unsafe_rpc: true,
        enable_unsynced_mining: true,
        disable_upnp: true, // UPnP registration might take some time and is not needed for this test
        ..Default::default()
    };
    // let total_fd_limit = kaspa_utils::fd_budget::get_limit() / 2 - 128;
    let total_fd_limit = 10;

    let mut kaspad1 = Daemon::new_random_with_args(args.clone(), total_fd_limit);
    let mut kaspad2 = Daemon::new_random_with_args(args, total_fd_limit);
    let rpc_client1 = kaspad1.start().await;
    let rpc_client2 = kaspad2.start().await;

    rpc_client2.add_peer(format!("127.0.0.1:{}", kaspad1.p2p_port).try_into().unwrap(), true).await.unwrap();
    tokio::time::sleep(Duration::from_secs(1)).await; // Let it connect
    assert_eq!(rpc_client2.get_connected_peer_info().await.unwrap().peer_info.len(), 1);

    let (sender, event_receiver) = async_channel::unbounded();
    rpc_client1.start(Some(Arc::new(ChannelNotify::new(sender)))).await;
    rpc_client1.start_notify(Default::default(), VirtualDaaScoreChangedScope {}.into()).await.unwrap();

    // Mine 10 blocks to daemon #1
    let mut last_block_hash = None;
    for i in 0..10 {
        let template = rpc_client1
            .get_block_template(Address::new(kaspad1.network.into(), kaspa_addresses::Version::PubKey, &[0; 32]), vec![])
            .await
            .unwrap();
        let header: Header = (&template.block.header).try_into().unwrap();
        last_block_hash = Some(header.hash);
        rpc_client1.submit_block(template.block, false).await.unwrap();

        while let Ok(notification) = match tokio::time::timeout(Duration::from_secs(1), event_receiver.recv()).await {
            Ok(res) => res,
            Err(elapsed) => panic!("expected virtual event before {}", elapsed),
        } {
            match notification {
                Notification::VirtualDaaScoreChanged(msg) if msg.virtual_daa_score == i + 1 => {
                    break;
                }
                Notification::VirtualDaaScoreChanged(msg) if msg.virtual_daa_score > i + 1 => {
                    panic!("DAA score too high for number of submitted blocks")
                }
                Notification::VirtualDaaScoreChanged(_) => {}
                _ => panic!("expected only DAA score notifications"),
            }
        }
    }

    tokio::time::sleep(Duration::from_secs(1)).await;
    // Expect the blocks to be relayed to daemon #2
    let dag_info = rpc_client2.get_block_dag_info().await.unwrap();
    assert_eq!(dag_info.block_count, 10);
    assert_eq!(dag_info.sink, last_block_hash.unwrap());

    // Check that acceptance data contains the expected coinbase tx ids
    let vc = rpc_client2
        .get_virtual_chain_from_block(
            SIMNET_GENESIS.hash, //
            true,
            None,
        )
        .await
        .unwrap();
    assert_eq!(vc.removed_chain_block_hashes.len(), 0);
    assert_eq!(vc.added_chain_block_hashes.len(), 10);
    assert_eq!(vc.accepted_transaction_ids.len(), 10);
    for accepted_txs_pair in vc.accepted_transaction_ids {
        assert_eq!(accepted_txs_pair.accepted_transaction_ids.len(), 1);
    }
}

/// Regression for PR #165 run 47590632729: `getBlockDagInfo` must return the sink and the
/// virtual DAA score from one virtual-state snapshot. Readers poll the RPC concurrently with
/// virtual commits on a linear Simnet chain, and every observation must pair a sink with the
/// DAA score that virtual has when that sink is selected. A torn read pairs a new sink with
/// the previous DAA score (the observed CI failure was `virtual_daa_score == sequence - 1`).
///
/// `cargo test --package kaspa-testing-integration --lib -- daemon_integration_tests::daemon_block_dag_info_pairs_sink_with_daa_score`
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn daemon_block_dag_info_pairs_sink_with_daa_score() {
    use std::{
        collections::HashMap,
        sync::atomic::{AtomicBool, Ordering},
    };

    init_allocator_with_default_settings();
    kaspa_core::log::try_init_logger("INFO");

    const BLOCKS: u64 = 300;
    const READERS: usize = 4;

    let args = Args { simnet: true, unsafe_rpc: true, enable_unsynced_mining: true, disable_upnp: true, ..Default::default() };
    let mut kaspad = Daemon::new_random_with_args(args, 10);
    let miner = kaspad.start().await;
    let pay_address = Address::new(kaspad.network.into(), kaspa_addresses::Version::PubKey, &[0; 32]);

    let initial = miner.get_block_dag_info().await.unwrap();
    assert_eq!(initial.sink, SIMNET_GENESIS.hash);
    // Expected virtual DAA score for each sink on the linear chain built below.
    let mut expected: HashMap<Hash, u64> = HashMap::from([(initial.sink, initial.virtual_daa_score)]);

    let stop = Arc::new(AtomicBool::new(false));
    let mut readers = Vec::with_capacity(READERS);
    for client in kaspad.new_clients(READERS).await {
        let stop = stop.clone();
        readers.push(tokio::spawn(async move {
            let mut observed = Vec::new();
            while !stop.load(Ordering::Relaxed) {
                let info = client.get_block_dag_info().await.unwrap();
                observed.push((info.sink, info.virtual_daa_score));
            }
            client.disconnect().await.unwrap();
            observed
        }));
    }

    for sequence in 1..=BLOCKS {
        let template = miner.get_block_template(pay_address.clone(), vec![]).await.unwrap();
        let header: Header = (&template.block.header).try_into().unwrap();
        miner.submit_block(template.block, false).await.unwrap();
        // Wait for this block to become the sink so the next template extends it and the
        // chain stays linear, which fixes the expected DAA score for every sink.
        let info = tokio::time::timeout(Duration::from_secs(10), async {
            loop {
                let info = miner.get_block_dag_info().await.unwrap();
                if info.sink == header.hash {
                    return info;
                }
                tokio::task::yield_now().await;
            }
        })
        .await
        .unwrap_or_else(|_| panic!("block {sequence} did not become the sink"));
        assert_eq!(info.virtual_daa_score, initial.virtual_daa_score + sequence, "block {sequence}");
        expected.insert(header.hash, initial.virtual_daa_score + sequence);
    }

    stop.store(true, Ordering::Relaxed);
    let mut observations = 0usize;
    let mut distinct_sinks = std::collections::HashSet::new();
    let mut torn = Vec::new();
    for reader in readers {
        for (sink, daa_score) in reader.await.unwrap() {
            observations += 1;
            distinct_sinks.insert(sink);
            match expected.get(&sink) {
                Some(&want) if want == daa_score => {}
                want => torn.push((sink, daa_score, want.copied())),
            }
        }
    }
    eprintln!(
        "daemon_block_dag_info_pairs_sink_with_daa_score: blocks={BLOCKS} readers={READERS} observations={observations} distinct_sinks={} torn={}",
        distinct_sinks.len(),
        torn.len()
    );
    // Fail closed if the readers did not overlap the virtual commits they are meant to race.
    assert!(distinct_sinks.len() as u64 > BLOCKS / 2, "readers observed only {} distinct sinks", distinct_sinks.len());
    assert!(torn.is_empty(), "incoherent getBlockDagInfo snapshots (sink, daa score, expected): {:?}", &torn[..torn.len().min(10)]);

    miner.disconnect().await.unwrap();
    drop(miner);
    kaspad.shutdown();
}

/// `cargo test --release --package kaspa-testing-integration --lib -- daemon_integration_tests::daemon_utxos_propagation_test`
#[tokio::test(flavor = "multi_thread", worker_threads = 1)]
async fn daemon_utxos_propagation_test() {
    #[cfg(feature = "heap")]
    let _profiler = dhat::Profiler::builder().file_name("kaspa-testing-integration-heap.json").build();

    kaspa_core::log::try_init_logger(
        "INFO,kaspa_testing_integration=trace,kaspa_notify=debug,kaspa_rpc_core=debug,kaspa_grpc_client=debug",
    );

    let args = Args {
        simnet: true,
        unsafe_rpc: true,
        enable_unsynced_mining: true,
        disable_upnp: true, // UPnP registration might take some time and is not needed for this test
        utxoindex: true,
        ..Default::default()
    };
    let total_fd_limit = 10;

    let coinbase_maturity = SIMNET_PARAMS.coinbase_maturity();
    let mut kaspad1 = Daemon::new_random_with_args(args.clone(), total_fd_limit);
    let mut kaspad2 = Daemon::new_random_with_args(args, total_fd_limit);
    let rpc_client1 = kaspad1.start().await;
    let rpc_client2 = kaspad2.start().await;

    // Let rpc_client1 receive virtual DAA score changed notifications
    let (sender1, event_receiver1) = async_channel::unbounded();
    rpc_client1.start(Some(Arc::new(ChannelNotify::new(sender1)))).await;
    rpc_client1.start_notify(Default::default(), VirtualDaaScoreChangedScope {}.into()).await.unwrap();

    // Connect kaspad2 to kaspad1
    rpc_client2.add_peer(format!("127.0.0.1:{}", kaspad1.p2p_port).try_into().unwrap(), true).await.unwrap();
    let check_client = rpc_client2.clone();
    wait_for(
        50,
        20,
        move || {
            async fn peer_connected(client: GrpcClient) -> bool {
                client.get_connected_peer_info().await.unwrap().peer_info.len() == 1
            }
            Box::pin(peer_connected(check_client.clone()))
        },
        "the nodes did not connect to each other",
    )
    .await;

    // Mining key and address
    let (miner_sk, miner_pk) = secp256k1::generate_keypair(&mut thread_rng());
    let miner_address =
        Address::new(kaspad1.network.into(), kaspa_addresses::Version::PubKey, &miner_pk.x_only_public_key().0.serialize());
    let miner_spk = pay_to_address_script(&miner_address);

    // User key and address
    let (_user_sk, user_pk) = secp256k1::generate_keypair(&mut thread_rng());
    let user_address =
        Address::new(kaspad1.network.into(), kaspa_addresses::Version::PubKey, &user_pk.x_only_public_key().0.serialize());

    // Some dummy non-monitored address
    let blank_address = Address::new(kaspad1.network.into(), kaspa_addresses::Version::PubKey, &[0; 32]);

    // Create a multi-listener RPC client on each node. Multi-listener subscriptions are propagated
    // upstream asynchronously, so subscribe to the streams used by mine_block before the long initial
    // mining run and later verify that notifications actually flowed through both listeners.
    let mut clients = vec![ListeningClient::connect(&kaspad2).await, ListeningClient::connect(&kaspad1).await];
    for x in clients.iter_mut() {
        x.start_notify(BlockAddedScope {}.into()).await.unwrap();
        x.start_notify(VirtualDaaScoreChangedScope {}.into()).await.unwrap();
    }

    // Mine 1000 blocks to daemon #1
    let initial_blocks = coinbase_maturity;
    let mut last_block_hash = None;
    for i in 0..initial_blocks {
        let template = rpc_client1.get_block_template(miner_address.clone(), vec![]).await.unwrap();
        let header: Header = (&template.block.header).try_into().unwrap();
        last_block_hash = Some(header.hash);
        rpc_client1.submit_block(template.block, false).await.unwrap();

        while let Ok(notification) = match tokio::time::timeout(Duration::from_secs(1), event_receiver1.recv()).await {
            Ok(res) => res,
            Err(elapsed) => panic!("expected virtual event before {}", elapsed),
        } {
            match notification {
                Notification::VirtualDaaScoreChanged(msg) if msg.virtual_daa_score == i + 1 => {
                    break;
                }
                Notification::VirtualDaaScoreChanged(msg) if msg.virtual_daa_score > i + 1 => {
                    panic!("DAA score too high for number of submitted blocks")
                }
                Notification::VirtualDaaScoreChanged(_) => {}
                _ => panic!("expected only DAA score notifications"),
            }
        }
    }

    let check_client = rpc_client2.clone();
    wait_for(
        50,
        20,
        move || {
            async fn daa_score_reached(client: GrpcClient) -> bool {
                let virtual_daa_score = client.get_server_info().await.unwrap().virtual_daa_score;
                trace!("Virtual DAA score: {}", virtual_daa_score);
                virtual_daa_score == SIMNET_PARAMS.coinbase_maturity()
            }
            Box::pin(daa_score_reached(check_client.clone()))
        },
        "the nodes did not add and relay all the initial blocks",
    )
    .await;

    // Expect the blocks to be relayed to daemon #2
    let dag_info = rpc_client2.get_block_dag_info().await.unwrap();
    assert_eq!(dag_info.block_count, initial_blocks);
    assert_eq!(dag_info.sink, last_block_hash.unwrap());

    // Check that acceptance data contains the expected coinbase tx ids
    let vc = rpc_client2.get_virtual_chain_from_block(SIMNET_GENESIS.hash, true, None).await.unwrap();
    assert_eq!(vc.removed_chain_block_hashes.len(), 0);
    assert_eq!(vc.added_chain_block_hashes.len() as u64, initial_blocks);
    assert_eq!(vc.accepted_transaction_ids.len() as u64, initial_blocks);
    for accepted_txs_pair in vc.accepted_transaction_ids {
        assert_eq!(accepted_txs_pair.accepted_transaction_ids.len(), 1);
    }

    // Use the initial mining run as a readiness barrier for the multi-listener notification stack,
    // then consume the warm-up history through the final block and virtual DAA notifications so
    // the following mine_block calls observe only fresh notifications.
    let last_block_hash = last_block_hash.unwrap();
    let timeout_per_notification = Duration::from_secs(10);
    for x in clients.iter() {
        x.wait_for_notification(EventType::BlockAdded, timeout_per_notification, |notification| {
            matches!(notification, Notification::BlockAdded(notification) if notification.block.header.hash == last_block_hash)
        })
        .await;
        x.wait_for_notification(EventType::VirtualDaaScoreChanged, timeout_per_notification, |notification| {
            matches!(notification, Notification::VirtualDaaScoreChanged(notification) if notification.virtual_daa_score == initial_blocks)
        })
        .await;
        x.block_added_listener().unwrap().drain();
        x.virtual_daa_score_changed_listener().unwrap().drain();
    }

    // Subscribe to address-filtered UTXO notifications only after the initial maturity mining, so
    // the UTXO listener does not accumulate the 1000 coinbase notifications above.
    for x in clients.iter_mut() {
        x.start_notify(UtxosChangedScope::new(vec![miner_address.clone(), user_address.clone()]).into()).await.unwrap();
    }

    // Mine some extra blocks so the latest miner reward is added to its balance and some UTXOs reach maturity
    const EXTRA_BLOCKS: usize = 10;
    for _ in 0..EXTRA_BLOCKS {
        mine_block(blank_address.clone(), &rpc_client1, &clients).await;
    }

    // Check the balance of the miner address
    let miner_balance = rpc_client2.get_balance_by_address(miner_address.clone()).await.unwrap();
    assert_eq!(miner_balance, initial_blocks * SIMNET_PARAMS.pre_deflationary_phase_base_subsidy);
    let miner_balance = rpc_client1.get_balance_by_address(miner_address.clone()).await.unwrap();
    assert_eq!(miner_balance, initial_blocks * SIMNET_PARAMS.pre_deflationary_phase_base_subsidy);

    // Get the miner UTXOs
    let utxos = fetch_spendable_utxos(&rpc_client1, miner_address.clone(), coinbase_maturity).await;
    assert_eq!(utxos.len(), EXTRA_BLOCKS - 1);
    for utxo in utxos.iter() {
        assert!(utxo.1.is_coinbase);
        assert_eq!(utxo.1.amount, SIMNET_PARAMS.pre_deflationary_phase_base_subsidy);
        assert_eq!(utxo.1.script_public_key, miner_spk);
    }

    // Drain UTXOs and Virtual DAA score changed notification channels
    clients.iter().for_each(|x| x.utxos_changed_listener().unwrap().drain());
    clients.iter().for_each(|x| x.virtual_daa_score_changed_listener().unwrap().drain());

    // Spend some coins - sending funds from miner address to user address
    // The transaction here is later used to verify utxo return address RPC
    const NUMBER_INPUTS: u64 = 2;
    const NUMBER_OUTPUTS: u64 = 2;
    const TX_AMOUNT: u64 = SIMNET_PARAMS.pre_deflationary_phase_base_subsidy * (NUMBER_INPUTS * 5 - 1) / 5;
    let selected_utxos = &utxos[0..NUMBER_INPUTS as usize];
    let tx_script_public_key = pay_to_address_script(&user_address);
    let inputs = selected_utxos
        .iter()
        .map(|(op, _)| TransactionInput {
            previous_outpoint: *op,
            signature_script: vec![],
            sequence: 0,
            compute_commit: ComputeBudget(0).into(),
        })
        .collect();
    let outputs = (0..NUMBER_OUTPUTS)
        .map(|_| TransactionOutput {
            value: TX_AMOUNT / NUMBER_OUTPUTS,
            script_public_key: tx_script_public_key.clone(),
            covenant: None,
        })
        .collect();
    let unsigned_tx = Transaction::new(TX_VERSION_TOCCATA, inputs, outputs, 0, SUBNETWORK_ID_NATIVE, 0, vec![]);
    let signed_tx = sign_with_multiple_v2(
        MutableTransaction::with_entries(unsigned_tx, selected_utxos.iter().map(|(_, entry)| entry.clone()).collect()),
        &[miner_sk.secret_bytes()],
    )
    .unwrap();
    let mut transaction = signed_tx.tx;
    let per_input_compute_budget_commitment: u16 = 300; // ~30k-gram per-input upper bound
    transaction.inputs.iter_mut().for_each(|input| input.compute_commit = ComputeBudget(per_input_compute_budget_commitment).into());
    rpc_client1.submit_transaction((&transaction).into(), false).await.unwrap();

    let check_client = rpc_client1.clone();
    let transaction_id = transaction.id();
    wait_for(
        50,
        20,
        move || {
            async fn transaction_in_mempool(client: GrpcClient, transaction_id: RpcTransactionId) -> bool {
                let entry = client.get_mempool_entry(transaction_id, false, false).await;
                entry.is_ok()
            }
            Box::pin(transaction_in_mempool(check_client.clone(), transaction_id))
        },
        "the transaction was not added to the mempool",
    )
    .await;

    mine_block(blank_address.clone(), &rpc_client1, &clients).await;

    // Check UTXOs changed notifications
    for x in clients.iter() {
        let Notification::UtxosChanged(uc) = x.utxos_changed_listener().unwrap().receiver.recv().await.unwrap() else {
            panic!("wrong notification type")
        };
        assert!(uc.removed.iter().all(|x| x.address.is_some() && *x.address.as_ref().unwrap() == miner_address));
        assert!(uc.added.iter().all(|x| x.address.is_some() && *x.address.as_ref().unwrap() == user_address));
        assert_eq!(uc.removed.len() as u64, NUMBER_INPUTS);
        assert_eq!(uc.added.len() as u64, NUMBER_OUTPUTS);
        assert_eq!(
            uc.removed.iter().map(|x| x.utxo_entry.amount).sum::<u64>(),
            SIMNET_PARAMS.pre_deflationary_phase_base_subsidy * NUMBER_INPUTS
        );
        assert_eq!(uc.added.iter().map(|x| x.utxo_entry.amount).sum::<u64>(), TX_AMOUNT);
    }

    // Check the balance of both miner and user addresses
    for x in clients.iter() {
        let miner_balance = x.get_balance_by_address(miner_address.clone()).await.unwrap();
        assert_eq!(miner_balance, (initial_blocks - NUMBER_INPUTS) * SIMNET_PARAMS.pre_deflationary_phase_base_subsidy);

        let user_balance = x.get_balance_by_address(user_address.clone()).await.unwrap();
        assert_eq!(user_balance, TX_AMOUNT);
    }

    // UTXO Return Address Test
    // Mine another block to accept the transactions from the previous block
    // The tx above is sending from miner address to user address
    mine_block(blank_address.clone(), &rpc_client1, &clients).await;
    let new_utxos = rpc_client1.get_utxos_by_addresses(vec![user_address]).await.unwrap();
    let new_utxo = new_utxos
        .iter()
        .find(|utxo| utxo.outpoint.transaction_id == transaction.id())
        .expect("Did not find a utxo for the tx we just created but expected to");

    let utxo_return_address = rpc_client1
        .get_utxo_return_address(new_utxo.outpoint.transaction_id, new_utxo.utxo_entry.block_daa_score)
        .await
        .expect("We just created the tx and utxo here");

    assert_eq!(miner_address, utxo_return_address);

    // Terminate multi-listener clients
    for x in clients.iter() {
        x.disconnect().await.unwrap();
        x.join().await.unwrap();
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 1)]
async fn daemon_compute_budget_relay_test() {
    init_allocator_with_default_settings();
    kaspa_core::log::try_init_logger("INFO");

    let compute_budget_relay_test_params =
        PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("testdata/params/compute_budget_relay_test_params.json");

    let args = Args {
        simnet: true,
        unsafe_rpc: true,
        enable_unsynced_mining: true,
        disable_upnp: true,
        disable_dns_seeding: true,
        utxoindex: true,
        outbound_target: 0,
        override_params_file: Some(compute_budget_relay_test_params.to_string_lossy().to_string()),
        ..Default::default()
    };
    let total_fd_limit = 10;

    let coinbase_maturity = 0;
    let mut kaspad1 = Daemon::new_random_with_args(args.clone(), total_fd_limit);
    let mut kaspad2 = Daemon::new_random_with_args(args, total_fd_limit);
    let rpc_client1 = kaspad1.start().await;
    let rpc_client2 = kaspad2.start().await;

    rpc_client2.add_peer(format!("127.0.0.1:{}", kaspad1.p2p_port).try_into().unwrap(), true).await.unwrap();
    let check_client = rpc_client2.clone();
    wait_for(
        50,
        40,
        move || {
            async fn peer_connected(client: GrpcClient) -> bool {
                client.get_connected_peer_info().await.unwrap().peer_info.len() == 1
            }
            Box::pin(peer_connected(check_client.clone()))
        },
        "the nodes did not connect to each other",
    )
    .await;

    let (miner_sk, miner_pk) = secp256k1::generate_keypair(&mut thread_rng());
    let miner_address =
        Address::new(kaspad1.network.into(), kaspa_addresses::Version::PubKey, &miner_pk.x_only_public_key().0.serialize());
    let (_user_sk, user_pk) = secp256k1::generate_keypair(&mut thread_rng());
    let user_address =
        Address::new(kaspad1.network.into(), kaspa_addresses::Version::PubKey, &user_pk.x_only_public_key().0.serialize());

    let mut last_block_hash = None;
    for _ in 0..coinbase_maturity {
        let template = rpc_client1.get_block_template(miner_address.clone(), vec![]).await.unwrap();
        let header: Header = (&template.block.header).try_into().unwrap();
        last_block_hash = Some(header.hash);
        rpc_client1.submit_block(template.block, false).await.unwrap();
    }

    if let Some(expected_sink) = last_block_hash {
        let check_client = rpc_client2.clone();
        wait_for(
            50,
            40,
            move || {
                async fn node_synced(client: GrpcClient, expected_sink: Hash) -> bool {
                    let info = client.get_block_dag_info().await.unwrap();
                    info.sink == expected_sink
                }
                Box::pin(node_synced(check_client.clone(), expected_sink))
            },
            "node #2 did not sync to node #1 tip",
        )
        .await;
    }

    const EXTRA_BLOCKS: usize = 10;
    for _ in 0..EXTRA_BLOCKS {
        let template = rpc_client1.get_block_template(miner_address.clone(), vec![]).await.unwrap();
        rpc_client1.submit_block(template.block, false).await.unwrap();
    }

    let expected_sink = rpc_client1.get_block_dag_info().await.unwrap().sink;
    let check_client = rpc_client2.clone();
    wait_for(
        50,
        200,
        move || {
            async fn node_synced(client: GrpcClient, expected_sink: Hash) -> bool {
                client.get_block_dag_info().await.unwrap().sink == expected_sink
            }
            Box::pin(node_synced(check_client.clone(), expected_sink))
        },
        "node #2 did not catch up after extra blocks",
    )
    .await;

    if rpc_client2.get_connected_peer_info().await.unwrap().peer_info.is_empty() {
        rpc_client2.add_peer(format!("127.0.0.1:{}", kaspad1.p2p_port).try_into().unwrap(), true).await.unwrap();
        let check_client = rpc_client2.clone();
        wait_for(
            50,
            200,
            move || {
                async fn peer_connected(client: GrpcClient) -> bool {
                    client.get_connected_peer_info().await.unwrap().peer_info.len() == 1
                }
                Box::pin(peer_connected(check_client.clone()))
            },
            "the nodes were disconnected before transaction submission",
        )
        .await;
    }

    let check_client1 = rpc_client1.clone();
    let check_client2 = rpc_client2.clone();
    wait_for(
        50,
        600,
        move || {
            async fn tips_aligned(client1: GrpcClient, client2: GrpcClient) -> bool {
                let tip1 = client1.get_block_dag_info().await.unwrap().sink;
                let tip2 = client2.get_block_dag_info().await.unwrap().sink;
                tip1 == tip2
            }
            Box::pin(tips_aligned(check_client1.clone(), check_client2.clone()))
        },
        "the nodes did not align to the same tip before transaction submission",
    )
    .await;

    let utxos = fetch_spendable_utxos(&rpc_client1, miner_address.clone(), coinbase_maturity).await;
    const NUMBER_INPUTS: u64 = 2;
    const NUMBER_OUTPUTS: u64 = 2;
    const PER_INPUT_COMPUTE_BUDGET: u16 = 30;
    const EXTRA_FEE: u64 = 10_000;
    let oldest_utxos_start = utxos.len() - NUMBER_INPUTS as usize;
    let selected_utxos = &utxos[oldest_utxos_start..];
    let total_in = selected_utxos.iter().map(|x| x.1.amount).sum::<u64>();
    let script_public_key = pay_to_address_script(&user_address);
    let build_transaction = |tx_output_amount: u64| {
        let inputs = selected_utxos
            .iter()
            .map(|(op, _)| TransactionInput {
                previous_outpoint: *op,
                signature_script: vec![],
                sequence: 0,
                compute_commit: ComputeBudget(0).into(),
            })
            .collect();
        let outputs = (0..NUMBER_OUTPUTS)
            .map(|_| TransactionOutput {
                value: tx_output_amount / NUMBER_OUTPUTS,
                script_public_key: script_public_key.clone(),
                covenant: None,
            })
            .collect();
        let unsigned_tx = Transaction::new(TX_VERSION_TOCCATA, inputs, outputs, 0, SUBNETWORK_ID_NATIVE, 0, vec![]);
        sign_with_multiple_v2(
            MutableTransaction::with_entries(unsigned_tx, selected_utxos.iter().map(|(_, entry)| entry.clone()).collect()),
            &[miner_sk.secret_bytes()],
        )
        .unwrap()
        .tx
    };

    let tx_fee = fee::calc_from_probe(|| {
        let mut tx = build_transaction(total_in);
        tx.inputs.iter_mut().for_each(|input| input.compute_commit = ComputeBudget(PER_INPUT_COMPUTE_BUDGET).into());
        tx
    })
    .saturating_add(EXTRA_FEE);
    let tx_amount = total_in.checked_sub(tx_fee).expect("expected enough input value for test transaction fee");

    let mut transaction = build_transaction(tx_amount);
    transaction.inputs.iter_mut().for_each(|input| input.compute_commit = ComputeBudget(PER_INPUT_COMPUTE_BUDGET).into());
    assert!(
        transaction.inputs.iter().any(|input| input.compute_commit.compute_budget().unwrap() > 0),
        "expected non-zero compute_budget commitment for v1 transaction"
    );
    let transaction_id = transaction.id();
    rpc_client1.submit_transaction((&transaction).into(), false).await.unwrap();

    let check_client = rpc_client1.clone();
    wait_for(
        50,
        200,
        move || {
            async fn transaction_in_mempool(client: GrpcClient, transaction_id: RpcTransactionId) -> bool {
                client.get_mempool_entry(transaction_id, false, false).await.is_ok()
            }
            Box::pin(transaction_in_mempool(check_client.clone(), transaction_id))
        },
        "the transaction was not added to node #1 mempool",
    )
    .await;

    let node1_entry = rpc_client1.get_mempool_entry(transaction_id, false, false).await.unwrap();
    assert_eq!(node1_entry.transaction.version, TX_VERSION_TOCCATA);
    let node1_compute_budget = node1_entry.transaction.inputs[0].compute_budget;
    assert!(node1_compute_budget > 0, "expected non-zero compute_budget on node #1 mempool tx");

    let template = rpc_client1.get_block_template(miner_address.clone(), vec![]).await.unwrap();
    let mined_header: Header = (&template.block.header).try_into().unwrap();
    let mined_block_hash = mined_header.hash;
    rpc_client1.submit_block(template.block, false).await.unwrap();

    let check_client = rpc_client2.clone();
    wait_for(
        50,
        200,
        move || {
            async fn node_synced(client: GrpcClient, expected_sink: Hash) -> bool {
                client.get_block_dag_info().await.unwrap().sink == expected_sink
            }
            Box::pin(node_synced(check_client.clone(), mined_block_hash))
        },
        "node #2 did not receive the mined block with the transaction",
    )
    .await;

    let block2 = rpc_client2.get_block(mined_block_hash, true).await.unwrap();
    let included_tx = block2
        .transactions
        .iter()
        .find(|tx| tx.verbose_data.as_ref().is_some_and(|vd| vd.transaction_id == transaction_id))
        .expect("node #2 block does not include the submitted transaction");

    assert_eq!(included_tx.version, TX_VERSION_TOCCATA);
    let included_compute_budget = included_tx.inputs[0].compute_budget;
    assert!(included_compute_budget > 0, "expected non-zero compute_budget on propagated block tx");
    assert_eq!(included_compute_budget, node1_compute_budget);

    rpc_client1.disconnect().await.unwrap();
    rpc_client2.disconnect().await.unwrap();
    kaspad1.shutdown();
    kaspad2.shutdown();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 1)]
async fn daemon_rejects_transactions_with_inconsistent_input_mass_and_version() {
    init_allocator_with_default_settings();
    kaspa_core::log::try_init_logger("INFO");

    let compute_budget_relay_test_params =
        PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("testdata/params/compute_budget_relay_test_params.json");
    let args = Args {
        simnet: true,
        unsafe_rpc: true,
        enable_unsynced_mining: true,
        disable_upnp: true,
        disable_dns_seeding: true,
        utxoindex: true,
        outbound_target: 0,
        override_params_file: Some(compute_budget_relay_test_params.to_string_lossy().to_string()),
        ..Default::default()
    };

    let mut kaspad = Daemon::new_random_with_args(args, 10);
    let rpc_client = kaspad.start().await;

    let (miner_sk, miner_pk) = secp256k1::generate_keypair(&mut thread_rng());
    let miner_address =
        Address::new(kaspad.network.into(), kaspa_addresses::Version::PubKey, &miner_pk.x_only_public_key().0.serialize());
    let pay_spk = pay_to_address_script(&miner_address);
    let miner_schnorr_key = secp256k1::Keypair::from_secret_key(secp256k1::SECP256K1, &miner_sk);

    for _ in 0..4 {
        let template = rpc_client.get_block_template(miner_address.clone(), vec![]).await.unwrap();
        rpc_client.submit_block(template.block, false).await.unwrap();
    }

    let utxos = fetch_spendable_utxos(&rpc_client, miner_address.clone(), 0).await;
    assert!(utxos.len() >= 2, "expected enough spendable UTXOs for malformed transaction tests");

    let build_single_input_tx = |version: u16, selected_utxo: &(TransactionOutpoint, UtxoEntry)| {
        let fee = fee::calc_for_plain_standard_tx(1, 1);
        let output_value = selected_utxo.1.amount.checked_sub(fee).expect("expected enough input value for test fee");
        let compute_commit = ComputeBudget(0).into(); // set correctly by sign below
        let tx = Transaction::new(
            version,
            vec![TransactionInput { previous_outpoint: selected_utxo.0, signature_script: vec![], sequence: 0, compute_commit }],
            vec![TransactionOutput { value: output_value, script_public_key: pay_spk.clone(), covenant: None }],
            0,
            SUBNETWORK_ID_NATIVE,
            0,
            vec![],
        );
        sign(MutableTransaction::with_entries(tx, vec![selected_utxo.1.clone()]), miner_schnorr_key).tx
    };

    let v1_tx = build_single_input_tx(TX_VERSION_TOCCATA, &utxos[0]);
    let valid_v1_rpc_tx: RpcTransaction = (&v1_tx).into();
    let mut malformed_v1_rpc_tx = valid_v1_rpc_tx.clone();
    malformed_v1_rpc_tx.inputs[0].sig_op_count = 1;
    assert!(
        rpc_client.submit_transaction(malformed_v1_rpc_tx, false).await.is_err(),
        "expected v1 transaction with non-zero sig_op_count to be rejected at the daemon boundary"
    );

    let v0_tx = build_single_input_tx(TX_VERSION, &utxos[1]);
    let valid_v0_rpc_tx: RpcTransaction = (&v0_tx).into();
    let mut malformed_v0_rpc_tx: RpcTransaction = valid_v0_rpc_tx.clone();
    malformed_v0_rpc_tx.inputs[0].compute_budget = 1;
    assert!(
        rpc_client.submit_transaction(malformed_v0_rpc_tx, false).await.is_err(),
        "expected v0 transaction with non-zero compute_budget to be rejected at the daemon boundary"
    );

    rpc_client.submit_transaction(valid_v1_rpc_tx, false).await.expect("expected the valid v1 transaction to be accepted");
    rpc_client.submit_transaction(valid_v0_rpc_tx, false).await.expect("expected the valid v0 transaction to be accepted");

    rpc_client.disconnect().await.unwrap();
    kaspad.shutdown();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 1)]
async fn daemon_pruning_seqcommit_sync_test() {
    init_allocator_with_default_settings();
    kaspa_core::log::try_init_logger("INFO,kaspa_testing_integration=trace,kaspa_rpc_core=debug");

    let override_params_path = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("testdata/params/seqcommit_sync_test_params.json");
    let params = load_override_params(&override_params_path);

    let args = Args {
        simnet: true,
        unsafe_rpc: true,
        enable_unsynced_mining: true,
        disable_upnp: true,
        utxoindex: true,
        override_params_file: Some(override_params_path.to_string_lossy().to_string()),
        ..Default::default()
    };

    let total_fd_limit = 10;
    let mut kaspad1 = Daemon::new_random_with_args(args.clone(), total_fd_limit);
    let rpc_client1 = kaspad1.start().await;

    let (miner_sk, miner_pk) = secp256k1::generate_keypair(&mut thread_rng());
    let miner_address =
        Address::new(kaspad1.network.into(), kaspa_addresses::Version::PubKey, &miner_pk.x_only_public_key().0.serialize());
    let miner_schnorr_key = secp256k1::Keypair::from_secret_key(secp256k1::SECP256K1, &miner_sk);

    // Step 1: advance the chain to ~1.5 * finality depth from genesis.
    // We will create a seqcommit transaction at that height, referencing a block
    // almost a full finality_depth below the tip (KIP-21 seqcommit look-back is
    // bounded by `finality_depth`).
    let finality_depth = params.finality_depth();
    let initial_blocks = finality_depth.saturating_mul(3).saturating_div(2) as usize;
    for _ in 0..initial_blocks {
        let template = rpc_client1.get_block_template(miner_address.clone(), vec![]).await.unwrap();
        rpc_client1.submit_block(template.block, false).await.unwrap();
    }

    let mined_check = rpc_client1.clone();
    wait_for(
        50,
        40,
        move || {
            let client = mined_check.clone();
            Box::pin(async move { client.get_server_info().await.unwrap().virtual_daa_score >= initial_blocks as u64 })
        },
        "syncer did not reach the initial finality depth target",
    )
    .await;

    // Choose a target almost a full finality_depth below the current tip, leaving
    // a small buffer for the confirmation and spend blocks.
    let dag_info = rpc_client1.get_block_dag_info().await.unwrap();
    let remaining = finality_depth.saturating_sub(3);
    let target_block = walk_parent_chain(&rpc_client1, dag_info.sink, remaining).await;

    // Build a P2SH redeem script that exercises OpChainblockSeqCommit.
    let mut builder = ScriptBuilder::new();
    builder.add_data(&target_block.as_bytes()).unwrap();
    builder.add_op(codes::OpChainblockSeqCommit).unwrap();
    builder.add_op(codes::OpDrop).unwrap();
    builder.add_op(codes::OpTrue).unwrap();
    let redeem_script = builder.drain();
    let seqcommit_spk = pay_to_script_hash_script(&redeem_script);

    // Fund the P2SH output and confirm it on the syncer at ~1.5 * finality depth.
    let utxos = fetch_spendable_utxos(&rpc_client1, miner_address.clone(), 10).await;
    let input_utxos = &utxos[0..1];
    let total_in = input_utxos.iter().map(|x| x.1.amount).sum::<u64>();
    let fee = fee::calc_for_plain_standard_tx(input_utxos.len(), 1);
    let outputs = vec![TransactionOutput { value: total_in - fee, script_public_key: seqcommit_spk.clone(), covenant: None }];
    let inputs = input_utxos.iter().map(|(op, _)| TransactionInput::new(*op, vec![], 0, 1)).collect();
    let unsigned_tx = Transaction::new(TX_VERSION, inputs, outputs, 0, SUBNETWORK_ID_NATIVE, 0, vec![]);
    let signed_tx =
        sign(MutableTransaction::with_entries(unsigned_tx, input_utxos.iter().map(|(_, e)| e.clone()).collect()), miner_schnorr_key);
    let seqcommit_tx = signed_tx.tx.clone();
    rpc_client1.submit_transaction((&seqcommit_tx).into(), false).await.unwrap();

    let mempool_check = rpc_client1.clone();
    let seqcommit_tx_id = seqcommit_tx.id();
    wait_for(
        50,
        20,
        move || {
            let client = mempool_check.clone();
            Box::pin(async move { client.get_mempool_entry(seqcommit_tx_id, false, false).await.is_ok() })
        },
        "seqcommit transaction was not added to the mempool",
    )
    .await;

    let template = rpc_client1.get_block_template(miner_address.clone(), vec![]).await.unwrap();
    rpc_client1.submit_block(template.block, false).await.unwrap();

    // Spend the P2SH output to trigger seqcommit validation on the syncer while the target is
    // still within the finality depth of the spending block.
    let outpoint = TransactionOutpoint::new(seqcommit_tx.id(), 0);
    let pay_spk = pay_to_address_script(&miner_address);
    let signature_script = pay_to_script_hash_signature_script(redeem_script, vec![]).expect("canonical signature script");
    let spend_fee = fee::calc_for_plain_standard_tx_with_extra_serialized_bytes(1, 1, signature_script.len() as u64);
    let spend_value = total_in - fee - spend_fee;
    let spend_tx = Transaction::new(
        TX_VERSION,
        vec![TransactionInput::new(outpoint, signature_script, 0, 1)],
        vec![TransactionOutput { value: spend_value, script_public_key: pay_spk, covenant: None }],
        0,
        SUBNETWORK_ID_NATIVE,
        0,
        vec![],
    );
    rpc_client1.submit_transaction((&spend_tx).into(), false).await.unwrap();

    let template = rpc_client1.get_block_template(miner_address.clone(), vec![]).await.unwrap();
    rpc_client1.submit_block(template.block, false).await.unwrap();

    // Step 2: advance the pruning point so it moves off genesis and ends up above the
    // target block that the seqcommit script references.
    //
    // KIP-21: the seqcommit look-back is `finality_depth`, so the target sits at
    // depth ≈ F below the initial tip. Pruning samples space by F in blue_score, so
    // PP may need to advance to climb past the target.
    let mut dag_info = rpc_client1.get_block_dag_info().await.unwrap();
    let mut extra_blocks = 0usize;
    let extra_blocks_limit = params.pruning_depth().saturating_add(params.finality_depth()).saturating_add(30) as usize;
    while (dag_info.pruning_point_hash == SIMNET_GENESIS.hash
        || !is_ancestor_in_selected_parent_chain(&rpc_client1, dag_info.pruning_point_hash, target_block).await)
        && extra_blocks < extra_blocks_limit
    {
        let template = rpc_client1.get_block_template(miner_address.clone(), vec![]).await.unwrap();
        rpc_client1.submit_block(template.block, false).await.unwrap();
        extra_blocks += 1;
        dag_info = rpc_client1.get_block_dag_info().await.unwrap();
    }
    if dag_info.pruning_point_hash == SIMNET_GENESIS.hash {
        panic!("pruning point did not advance from genesis in time");
    }
    if !is_ancestor_in_selected_parent_chain(&rpc_client1, dag_info.pruning_point_hash, target_block).await {
        panic!("pruning point did not advance above the seqcommit target in time");
    }

    // Step 3: only now start the syncee and let it sync and validate the seqcommit flow.
    let mut kaspad2 = Daemon::new_random_with_args(args, total_fd_limit);
    let rpc_client2 = kaspad2.start().await;

    rpc_client2.add_peer(format!("127.0.0.1:{}", kaspad1.p2p_port).try_into().unwrap(), true).await.unwrap();
    let check_client = rpc_client2.clone();
    wait_for(
        50,
        40,
        move || {
            let client = check_client.clone();
            Box::pin(async move { client.get_connected_peer_info().await.unwrap().peer_info.len() == 1 })
        },
        "the nodes did not connect to each other",
    )
    .await;

    let sync_check = rpc_client2.clone();
    let target_daa_score = rpc_client1.get_server_info().await.unwrap().virtual_daa_score;
    wait_for(
        100,
        60,
        move || {
            let client = sync_check.clone();
            Box::pin(async move { client.get_server_info().await.unwrap().virtual_daa_score >= target_daa_score })
        },
        "syncee did not complete IBD",
    )
    .await;

    // The spend block is already mined before the pruning point moves, so the syncee
    // should validate it while syncing historical data.

    let synced_check = rpc_client2.clone();
    let final_score = rpc_client1.get_server_info().await.unwrap().virtual_daa_score;
    wait_for(
        100,
        40,
        move || {
            let client = synced_check.clone();
            Box::pin(async move { client.get_server_info().await.unwrap().virtual_daa_score >= final_score })
        },
        "syncee did not accept seqcommit block",
    )
    .await;

    rpc_client1.disconnect().await.unwrap();
    rpc_client2.disconnect().await.unwrap();
    kaspad1.shutdown();
    kaspad2.shutdown();
}

// IBD test focused on `sync_new_smt_state` (protocol/flows/src/ibd/flow.rs:635).
// Produces a non-trivial active-lanes SMT by submitting one transaction per
// distinct subnetwork_id — each distinct subnetwork_id creates a new lane (see
// consensus/src/pipeline/virtual_processor/utxo_validation.rs:532). With the
// `test-smt-small-chunks` feature active the stream uses SMT_CHUNK_SIZE=4 and
// SMT_FLOW_CONTROL_WINDOW=2, so `SMT_LANE_COUNT = 10` forces 3 chunks and one
// flow-control round-trip — exercising both chunked streaming and the
// RequestNextPruningPointSmtChunk handshake end to end.
#[tokio::test(flavor = "multi_thread", worker_threads = 1)]
async fn daemon_ibd_smt_state_sync_test() {
    const SMT_LANE_COUNT: usize = 10;
    const SMT_ANTICONE_COUNT: usize = 4;

    init_allocator_with_default_settings();
    kaspa_core::log::try_init_logger("INFO,kaspa_testing_integration=trace,kaspa_rpc_core=debug");

    let override_params_path = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("testdata/params/seqcommit_sync_test_params.json");
    let params = load_override_params(&override_params_path);

    let args = Args {
        simnet: true,
        unsafe_rpc: true,
        enable_unsynced_mining: true,
        disable_upnp: true,
        utxoindex: true,
        override_params_file: Some(override_params_path.to_string_lossy().to_string()),
        ..Default::default()
    };

    let total_fd_limit = 10;
    let mut kaspad1 = Daemon::new_random_with_args(args.clone(), total_fd_limit);
    let rpc_client1 = kaspad1.start().await;

    let (miner_sk, miner_pk) = secp256k1::generate_keypair(&mut thread_rng());
    let miner_address =
        Address::new(kaspad1.network.into(), kaspa_addresses::Version::PubKey, &miner_pk.x_only_public_key().0.serialize());
    let miner_schnorr_key = secp256k1::Keypair::from_secret_key(secp256k1::SECP256K1, &miner_sk);

    // Phase 1: mine enough blocks to mature SMT_LANE_COUNT coinbase outputs.
    let coinbase_maturity = params.coinbase_maturity();
    let initial_blocks = (coinbase_maturity as usize) + SMT_LANE_COUNT + 20;
    for _ in 0..initial_blocks {
        let template = rpc_client1.get_block_template(miner_address.clone(), vec![]).await.unwrap();
        rpc_client1.submit_block(template.block, false).await.unwrap();
    }

    let mined_check = rpc_client1.clone();
    wait_for(
        50,
        60,
        move || {
            let client = mined_check.clone();
            Box::pin(async move { client.get_server_info().await.unwrap().virtual_daa_score >= initial_blocks as u64 })
        },
        "syncer did not reach the initial mining target",
    )
    .await;

    let mut anticone_templates = Vec::with_capacity(SMT_ANTICONE_COUNT);
    for i in 0..SMT_ANTICONE_COUNT {
        let extra = format!("anticone-{i:02}").into_bytes();
        anticone_templates.push(rpc_client1.get_block_template(miner_address.clone(), extra).await.unwrap());
    }
    for template in anticone_templates {
        rpc_client1.submit_block(template.block, false).await.unwrap();
    }
    // Bury the siblings under a few chain blocks so virtual's selected
    // parent is past them when the lane txs come in.
    for _ in 0..10 {
        let template = rpc_client1.get_block_template(miner_address.clone(), vec![]).await.unwrap();
        rpc_client1.submit_block(template.block, false).await.unwrap();
    }

    // Phase 2: submit SMT_LANE_COUNT transactions, each on a distinct non-reserved
    // subnetwork_id, so every one populates a fresh lane in the active-lanes SMT.
    let utxos = fetch_spendable_utxos(&rpc_client1, miner_address.clone(), coinbase_maturity).await;
    assert!(utxos.len() >= SMT_LANE_COUNT, "syncer produced {} spendable utxos, need {}", utxos.len(), SMT_LANE_COUNT);

    let mut submitted_tx_ids: Vec<RpcTransactionId> = Vec::with_capacity(SMT_LANE_COUNT);
    for (i, (outpoint, entry)) in utxos.iter().take(SMT_LANE_COUNT).enumerate() {
        // Post-HF user-lane shape is `[namespace (4 bytes), 0×16]` with a
        // non-zero byte somewhere in bytes[1..4] (see
        // consensus/src/processes/transaction_validator/tx_validation_in_isolation.rs).
        // A distinct nonzero byte at position 3 keeps each lane_id unique while
        // conforming to the shape.
        let mut subnet_bytes = [0u8; 20];
        subnet_bytes[3] = (i as u8) + 1;
        let lane_subnet = SubnetworkId::from_bytes(subnet_bytes);

        let fee = fee::calc_for_plain_standard_tx(1, 1);
        assert!(entry.amount > fee, "coinbase utxo is too small to cover a tx fee");
        let out_value = entry.amount - fee;
        let unsigned_tx = Transaction::new(
            TX_VERSION_TOCCATA,
            vec![TransactionInput::new(*outpoint, vec![], 0, 1)],
            vec![TransactionOutput { value: out_value, script_public_key: pay_to_address_script(&miner_address), covenant: None }],
            0,
            lane_subnet,
            0,
            vec![],
        );
        let signed_tx = sign(MutableTransaction::with_entries(unsigned_tx, vec![entry.clone()]), miner_schnorr_key);
        let tx_id = signed_tx.tx.id();
        rpc_client1.submit_transaction((&signed_tx.tx).into(), false).await.unwrap();
        submitted_tx_ids.push(tx_id);
    }

    let mempool_check = rpc_client1.clone();
    let expected_ids = submitted_tx_ids.clone();
    wait_for(
        50,
        40,
        move || {
            let client = mempool_check.clone();
            let ids = expected_ids.clone();
            Box::pin(async move {
                for id in &ids {
                    if client.get_mempool_entry(*id, false, false).await.is_err() {
                        return false;
                    }
                }
                true
            })
        },
        "lane transactions did not reach the mempool",
    )
    .await;

    // Phase 3: mine enough additional blocks that the lane transactions land on
    // chain and the pruning point then advances off genesis. `pruning_depth` + a
    // comfortable margin guarantees the pruning point covers the lane txs.
    let finality_depth = params.finality_depth();
    let pruning_depth = params.pruning_depth();
    let blocks_after_txs = pruning_depth as usize + 60;
    for _ in 0..blocks_after_txs {
        let template = rpc_client1.get_block_template(miner_address.clone(), vec![]).await.unwrap();
        rpc_client1.submit_block(template.block, false).await.unwrap();
    }

    let mut dag_info = rpc_client1.get_block_dag_info().await.unwrap();
    let mut pruning_point_blue_score = rpc_client1.get_block(dag_info.pruning_point_hash, false).await.unwrap().header.blue_score;
    let mut extra_blocks = 0usize;
    let extra_blocks_limit = finality_depth as usize + 100;
    // The pruning point's blue_score must exceed finality_depth so the IBD
    // metadata call to `inactivity_shortcut_block_for_pov(pruning_point)` takes
    // the backward chain-walk branch instead of the shallow `Ok(genesis)`
    // early-return (which triggers when blue_score < finality_depth + 1).
    while (dag_info.pruning_point_hash == SIMNET_GENESIS.hash || pruning_point_blue_score <= finality_depth)
        && extra_blocks < extra_blocks_limit
    {
        let template = rpc_client1.get_block_template(miner_address.clone(), vec![]).await.unwrap();
        rpc_client1.submit_block(template.block, false).await.unwrap();
        extra_blocks += 1;
        dag_info = rpc_client1.get_block_dag_info().await.unwrap();
        pruning_point_blue_score = rpc_client1.get_block(dag_info.pruning_point_hash, false).await.unwrap().header.blue_score;
    }
    assert_ne!(dag_info.pruning_point_hash, SIMNET_GENESIS.hash, "syncer pruning point did not advance off genesis");
    assert!(
        pruning_point_blue_score > finality_depth,
        "syncer pruning point did not advance past finality depth: pp_bs={pruning_point_blue_score}, finality_depth={finality_depth}"
    );

    let target_daa_score = rpc_client1.get_server_info().await.unwrap().virtual_daa_score;
    let target_pruning_point = dag_info.pruning_point_hash;

    // Phase 4: bring up the syncee and connect it to the syncer.
    let mut kaspad2 = Daemon::new_random_with_args(args, total_fd_limit);
    let rpc_client2 = kaspad2.start().await;

    rpc_client2.add_peer(format!("127.0.0.1:{}", kaspad1.p2p_port).try_into().unwrap(), true).await.unwrap();
    let check_client = rpc_client2.clone();
    wait_for(
        50,
        40,
        move || {
            let client = check_client.clone();
            Box::pin(async move { client.get_connected_peer_info().await.unwrap().peer_info.len() == 1 })
        },
        "the nodes did not connect to each other",
    )
    .await;

    // Phase 5: wait for IBD (including `sync_new_smt_state`) to complete
    let sync_check = rpc_client2.clone();
    wait_for(
        100,
        600,
        move || {
            let client = sync_check.clone();
            Box::pin(async move {
                let server_info = client.get_server_info().await.unwrap();
                if server_info.virtual_daa_score < target_daa_score {
                    return false;
                }
                client.get_block_dag_info().await.unwrap().pruning_point_hash == target_pruning_point
            })
        },
        "syncee did not complete SMT-era IBD within timeout (suspected sync_new_smt_state stall)",
    )
    .await;

    // Phase 6: mine finality_depth + buffer blocks on the syncer and assert
    // the syncee catches up. Verifies syncer/syncee shortcut agreement for live
    // blocks whose target_bs lands in the IBD-imported lane range.
    let post_ibd_blocks = finality_depth as usize + 30;
    for _ in 0..post_ibd_blocks {
        let template = rpc_client1.get_block_template(miner_address.clone(), vec![]).await.unwrap();
        rpc_client1.submit_block(template.block, false).await.unwrap();
    }

    let post_ibd_target_score = rpc_client1.get_server_info().await.unwrap().virtual_daa_score;
    let post_ibd_target_pp = rpc_client1.get_block_dag_info().await.unwrap().pruning_point_hash;
    let post_ibd_check = rpc_client2.clone();
    wait_for(
        100,
        600,
        move || {
            let client = post_ibd_check.clone();
            Box::pin(async move {
                let server_info = client.get_server_info().await.unwrap();
                if server_info.virtual_daa_score < post_ibd_target_score {
                    return false;
                }
                client.get_block_dag_info().await.unwrap().pruning_point_hash == post_ibd_target_pp
            })
        },
        "syncee did not accept post-IBD blocks",
    )
    .await;

    rpc_client1.disconnect().await.unwrap();
    rpc_client2.disconnect().await.unwrap();
    kaspad1.shutdown();
    kaspad2.shutdown();
}

/// End-to-end proof of the shielded-state IBD import (consensus-reset blocker #1).
///
/// A fast-syncing node imports the UTXO set at the pruning point but, before this
/// fix, imported NO shielded state (frontier / anchor index / supply totals /
/// nullifier set). On a `shielded_coinbase` network every block mints a coinbase
/// note, so the shielded commitment tree is non-trivial at the pruning point; a
/// syncee that fails to seed it cannot recompute `shielded_state_root` and the
/// virtual processor wedges ("N disqualified vs 0 valid") the moment it tries to
/// validate the first post-pruning-point block's #24 coinbase commitment.
///
/// The base simnet params are transparent-coinbase, so this test overrides
/// `shielded_coinbase = true` (small-pruning simnet base, see
/// `shielded_ibd_sync_test_params.json`). It asserts three things:
///   1. the syncee completes IBD and reaches the syncer's pruning point + DAA
///      score (the shielded stream did not stall),
///   2. the syncee's shielded frontier AT the pruning point byte-matches the
///      syncer's (`get_shielded_tree_state`) — the seed is correct, not merely
///      non-empty,
///   3. the syncee accepts finality_depth+ blocks mined after IBD — i.e. it
///      revalidates live #24 shielded commitments against the seeded state, which
///      is exactly the wedge the fix removes.
#[tokio::test(flavor = "multi_thread", worker_threads = 1)]
async fn daemon_ibd_shielded_state_sync_test() {
    run_shielded_ibd(false, None, false).await;
}

#[cfg(feature = "phase6-staging-preview")]
#[tokio::test(flavor = "multi_thread", worker_threads = 1)]
async fn authority_integration_production_preview_promotes_shielded_ibd() {
    run_shielded_ibd(true, None, false).await;
}

#[cfg(feature = "phase6-staging-preview")]
#[tokio::test(flavor = "multi_thread", worker_threads = 1)]
async fn authority_integration_preview_reopens_imported_pruning_evidence() {
    run_payload_ibd(true, None, false, IbdPayloadFixture::PruningEvidenceReopen).await;
}

#[cfg(feature = "phase6-staging-preview")]
#[tokio::test(flavor = "multi_thread", worker_threads = 1)]
async fn authority_integration_preview_retries_written_pruning_utxos_before_live_reorg() {
    run_payload_ibd(
        true,
        Some(kaspa_consensus_core::api::StagingImportComponent::Utxo),
        true,
        IbdPayloadFixture::PruningEvidenceReopen,
    )
    .await;
}

#[cfg(feature = "phase6-staging-preview")]
#[tokio::test(flavor = "multi_thread", worker_threads = 1)]
async fn authority_integration_preview_retries_multi_page_pruning_utxos() {
    run_payload_ibd(true, Some(kaspa_consensus_core::api::StagingImportComponent::Utxo), true, IbdPayloadFixture::MultiPagePruning)
        .await;
}

#[cfg(feature = "phase6-staging-preview")]
#[tokio::test(flavor = "multi_thread", worker_threads = 1)]
async fn authority_integration_preview_recovers_descendants_after_header_sync() {
    run_payload_ibd(true, None, false, IbdPayloadFixture::DescendantRecovery).await;
}

#[cfg(feature = "phase6-staging-preview")]
#[tokio::test(flavor = "multi_thread", worker_threads = 1)]
async fn authority_integration_preview_cancels_interrupted_smt_peer() {
    run_shielded_ibd(true, Some(kaspa_consensus_core::api::StagingImportComponent::Smt), false).await;
}

#[cfg(feature = "phase6-staging-preview")]
#[tokio::test(flavor = "multi_thread", worker_threads = 1)]
async fn authority_integration_preview_cancels_interrupted_shielded_peer() {
    run_shielded_ibd(true, Some(kaspa_consensus_core::api::StagingImportComponent::Shielded), false).await;
}

#[cfg(feature = "phase6-staging-preview")]
#[tokio::test(flavor = "multi_thread", worker_threads = 1)]
async fn authority_integration_preview_restarts_after_interrupted_utxo_peer() {
    run_shielded_ibd(true, Some(kaspa_consensus_core::api::StagingImportComponent::Utxo), true).await;
}

#[cfg(feature = "phase6-staging-preview")]
#[tokio::test(flavor = "multi_thread", worker_threads = 1)]
async fn authority_integration_preview_interrupts_spent_nullifier_payload() {
    run_payload_ibd(true, Some(kaspa_consensus_core::api::StagingImportComponent::Shielded), true, IbdPayloadFixture::SpentNullifiers)
        .await;
}

#[cfg(feature = "phase6-staging-preview")]
#[tokio::test(flavor = "multi_thread", worker_threads = 1)]
async fn authority_integration_preview_interrupts_nonempty_utxo_payload() {
    run_payload_ibd(true, Some(kaspa_consensus_core::api::StagingImportComponent::Utxo), true, IbdPayloadFixture::Transparent).await;
}

#[cfg(feature = "phase6-staging-preview")]
#[tokio::test(flavor = "multi_thread", worker_threads = 1)]
async fn authority_integration_preview_cancels_partial_smt_write() {
    run_payload_ibd(true, Some(kaspa_consensus_core::api::StagingImportComponent::Smt), true, IbdPayloadFixture::Transparent).await;
}

#[cfg(all(feature = "phase6-staging-preview", unix))]
#[tokio::test(flavor = "multi_thread", worker_threads = 1)]
async fn authority_integration_preview_recovers_abrupt_smt_payload() {
    run_abrupt_payload_import("smt", IbdPayloadFixture::Transparent).await;
}

#[cfg(all(feature = "phase6-staging-preview", unix))]
#[tokio::test(flavor = "multi_thread", worker_threads = 1)]
async fn authority_integration_preview_recovers_abrupt_shielded_payload() {
    run_abrupt_payload_import("shielded", IbdPayloadFixture::SpentNullifiers).await;
}

#[cfg(all(feature = "phase6-staging-preview", unix))]
#[tokio::test(flavor = "multi_thread", worker_threads = 1)]
async fn authority_integration_preview_recovers_abrupt_utxo_payload() {
    run_abrupt_payload_import("utxo", IbdPayloadFixture::Transparent).await;
}

#[cfg(all(feature = "phase6-staging-preview", unix))]
#[tokio::test(flavor = "multi_thread", worker_threads = 1)]
async fn authority_integration_preview_recovers_abrupt_multi_page_pruning_utxos() {
    run_abrupt_payload_import("multi-page-utxo", IbdPayloadFixture::MultiPagePruning).await;
}

#[cfg(all(feature = "phase6-staging-preview", unix))]
#[tokio::test(flavor = "multi_thread", worker_threads = 1)]
async fn phase6_payload_crash_worker() {
    let Ok(root) = std::env::var("KASCADE_PHASE6_CRASH_ROOT") else { return };
    let component = std::env::var("KASCADE_PHASE6_CRASH_COMPONENT").unwrap();
    let (component, fixture) = match component.as_str() {
        "smt" => (kaspa_consensus_core::api::StagingImportComponent::Smt, IbdPayloadFixture::Transparent),
        "shielded" => (kaspa_consensus_core::api::StagingImportComponent::Shielded, IbdPayloadFixture::SpentNullifiers),
        "utxo" => (kaspa_consensus_core::api::StagingImportComponent::Utxo, IbdPayloadFixture::Transparent),
        "multi-page-utxo" => (kaspa_consensus_core::api::StagingImportComponent::Utxo, IbdPayloadFixture::MultiPagePruning),
        _ => panic!("unknown crash component"),
    };
    run_payload_ibd_at(true, Some(component), false, fixture, Some((root.into(), true))).await;
    panic!("crash worker returned before termination");
}

#[cfg(all(feature = "phase6-staging-preview", unix))]
async fn run_abrupt_payload_import(component: &str, fixture: IbdPayloadFixture) {
    use std::os::unix::process::ExitStatusExt;
    let root = tempfile::tempdir().unwrap();
    let mut child = tokio::process::Command::new(std::env::current_exe().unwrap())
        .arg("--exact")
        .arg("daemon_integration_tests::phase6_payload_crash_worker")
        .arg("--nocapture")
        .env("KASCADE_PHASE6_CRASH_ROOT", root.path())
        .env("KASCADE_PHASE6_CRASH_COMPONENT", component)
        .kill_on_drop(true)
        .spawn()
        .unwrap();
    tokio::time::timeout(Duration::from_secs(300), async {
        while !root.path().join("payload-written").exists() {
            if let Some(status) = child.try_wait().unwrap() {
                panic!("crash worker exited before its durable-write checkpoint: {status}");
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    })
    .await
    .expect("child never committed payload data");
    child.start_kill().unwrap();
    let status = child.wait().await.unwrap();
    assert_eq!(status.signal(), Some(9), "test must kill the process without graceful cleanup");
    eprintln!("Killed the {component} worker after its durable receiver-write checkpoint");
    run_payload_ibd_at(true, None, false, fixture, Some((root.path().to_path_buf(), false))).await;
}

#[cfg(feature = "phase6-staging-preview")]
async fn submit_ibd_fixture_lanes(rpc: &GrpcClient, miner: &Address, maturity: u64) {
    let utxos = fetch_spendable_utxos(rpc, miner.clone(), maturity).await;
    assert!(utxos.len() >= 10);
    let key = secp256k1::Keypair::from_seckey_slice(secp256k1::SECP256K1, &[9u8; 32]).unwrap();
    for (index, (outpoint, entry)) in utxos.iter().take(10).enumerate() {
        let mut subnet = [0u8; 20];
        subnet[3] = index as u8 + 1;
        let transaction = Transaction::new(
            TX_VERSION_TOCCATA,
            vec![TransactionInput::new(*outpoint, vec![], 0, 1)],
            vec![TransactionOutput {
                value: entry.amount - fee::calc_for_plain_standard_tx(1, 1),
                script_public_key: pay_to_address_script(miner),
                covenant: None,
            }],
            0,
            SubnetworkId::from_bytes(subnet),
            0,
            vec![],
        );
        let signed = sign(MutableTransaction::with_entries(transaction, vec![entry.clone()]), key);
        rpc.submit_transaction((&signed.tx).into(), false).await.unwrap();
    }
}

#[cfg(feature = "phase6-staging-preview")]
async fn split_pruning_fixture_reward(
    rpc: &GrpcClient,
    miner: &Address,
    outpoint: TransactionOutpoint,
    entry: UtxoEntry,
) -> RpcTransactionId {
    const OUTPUTS: u64 = 24;
    let value = (entry.amount - fee::calc_for_plain_standard_tx(1, OUTPUTS)) / OUTPUTS;
    let output = TransactionOutput { value, script_public_key: pay_to_address_script(miner), covenant: None };
    let transaction = Transaction::new(
        TX_VERSION_TOCCATA,
        vec![TransactionInput::new(outpoint, vec![], 0, 1)],
        vec![output; OUTPUTS as usize],
        0,
        SUBNETWORK_ID_NATIVE,
        0,
        vec![],
    );
    let key = secp256k1::Keypair::from_seckey_slice(secp256k1::SECP256K1, &[9u8; 32]).unwrap();
    let signed = sign(MutableTransaction::with_entries(transaction, vec![entry]), key);
    let id = signed.tx.id();
    rpc.submit_transaction((&signed.tx).into(), false).await.unwrap();
    id
}

#[cfg(feature = "phase6-staging-preview")]
#[tokio::test(flavor = "multi_thread", worker_threads = 1)]
async fn authority_integration_preview_rejects_tampered_nullifier_payload() {
    run_payload_ibd(true, None, false, IbdPayloadFixture::TamperedNullifiers).await;
}

#[cfg(feature = "phase6-staging-preview")]
#[tokio::test(flavor = "multi_thread", worker_threads = 1)]
async fn authority_integration_preview_reopens_after_tampered_nullifier_payload() {
    run_payload_ibd(true, None, true, IbdPayloadFixture::TamperedNullifiers).await;
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum IbdPayloadFixture {
    Original,
    SpentNullifiers,
    TamperedNullifiers,
    Transparent,
    #[cfg(feature = "phase6-staging-preview")]
    DescendantRecovery,
    #[cfg(feature = "phase6-staging-preview")]
    PruningEvidenceReopen,
    #[cfg(feature = "phase6-staging-preview")]
    MultiPagePruning,
}

impl IbdPayloadFixture {
    fn uses_transparent_coinbase(self) -> bool {
        match self {
            Self::Transparent => true,
            #[cfg(feature = "phase6-staging-preview")]
            Self::PruningEvidenceReopen | Self::MultiPagePruning => true,
            _ => false,
        }
    }

    #[cfg(feature = "phase6-staging-preview")]
    fn compares_pruning_evidence(self) -> bool {
        matches!(self, Self::PruningEvidenceReopen | Self::MultiPagePruning)
    }
}

fn capture_committed_pruning_utxos(
    session: &dyn kaspa_consensus_core::api::ConsensusApi,
    point: Hash,
    retry_pending_export: bool,
) -> Vec<(TransactionOutpoint, UtxoEntry)> {
    use kaspa_consensus_core::{errors::consensus::ConsensusError, muhash::MuHashExtensions};
    use kaspa_muhash::MuHash;

    // The pruning hash can be published before the exporter has applied the last
    // UTXO diff. Match the complete snapshot to the agreed header before capturing it.
    let expected_utxo_commitment = session.get_header(point).unwrap().utxo_commitment;
    let deadline = std::time::Instant::now() + Duration::from_secs(15);
    let pruning_utxos = loop {
        match session.get_pruning_point_utxos(point, None, 4096, false) {
            Ok(rows) => {
                assert!(rows.len() < 4096, "fixture pruning UTXO capture must cover the full set");
                let mut multiset = MuHash::new();
                for (outpoint, entry) in &rows {
                    multiset.add_utxo(outpoint, entry);
                }
                let commitment = multiset.finalize();
                if commitment == expected_utxo_commitment {
                    break rows;
                }
                assert!(
                    retry_pending_export,
                    "promoted pruning UTXO commitment {commitment} differs from header {expected_utxo_commitment}"
                );
            }
            Err(ConsensusError::UnexpectedPruningPoint) if retry_pending_export => {
                assert_eq!(session.pruning_point(), point);
            }
            Err(error) => panic!("could not capture pruning UTXOs: {error}"),
        }
        assert!(std::time::Instant::now() < deadline, "exporter did not finish applying the pruning point UTXOs");
        std::thread::sleep(Duration::from_millis(25));
    };
    assert!(!pruning_utxos.is_empty(), "transparent fixture has no pruning-point UTXOs");
    pruning_utxos
}

#[cfg(feature = "phase6-staging-preview")]
#[derive(Debug, PartialEq, Eq)]
struct PruningRecoveryEvidence {
    selected_child: Hash,
    selected_tip: Hash,
    finality_point: Hash,
    virtual_daa_score: u64,
    pruning_utxos: Vec<(TransactionOutpoint, UtxoEntry)>,
    virtual_utxos: Vec<(TransactionOutpoint, UtxoEntry)>,
    smt_commitments: [Hash; 3],
    smt_lanes: u64,
    shielded_root: [u8; 32],
}

#[cfg(feature = "phase6-staging-preview")]
impl PruningRecoveryEvidence {
    async fn capture(daemon: &Daemon, point: Hash, require_promotion: bool) -> Self {
        use kaspa_consensus_core::{
            blockstatus::BlockStatus::StatusUTXOValid, merkle::calc_hash_merkle_root, zkas_state_binding::extract_state_root,
        };

        let service = daemon.core.find(ConsensusManager::IDENT).unwrap();
        let manager = Arc::downcast::<ConsensusManager>(service.into_any_arc()).unwrap();
        tokio::task::spawn_blocking(move || {
            let active = manager.consensus();
            let session = active.unguarded_session_blocking();
            assert_eq!(session.pruning_point(), point);
            assert!(session.is_pruning_utxoset_stable());
            assert!(session.is_pruning_smt_stable());
            assert!(session.is_pruning_shielded_stable());
            if require_promotion {
                assert!(session.has_verified_staging_promotion().unwrap());
                assert!(!session.supports_verified_staging_import());
            }

            let path = session.get_virtual_chain_from_block(point, None).unwrap();
            assert!(path.removed.is_empty());
            let selected_child = *path.added.first().expect("pruning point must have a selected child");
            let selected_tip = session.get_sink();
            assert_eq!(path.added.last(), Some(&selected_tip));
            assert_eq!(session.get_headers_selected_tip(), selected_tip);
            assert_eq!(session.get_block_status(point), Some(StatusUTXOValid));
            assert_eq!(session.get_block_status(selected_child), Some(StatusUTXOValid));
            let child_header = session.get_header(selected_child).unwrap();
            let child = session.get_block(selected_child).unwrap();
            assert_eq!(child_header.direct_parents(), &[point]);
            assert_eq!(calc_hash_merkle_root(child.transactions.iter()), child_header.hash_merkle_root);
            let shielded_root = session.get_shielded_state_root(point).unwrap();
            assert_eq!(extract_state_root(&child.transactions[0].payload), Some(shielded_root));

            let smt = session.get_pruning_point_smt_metadata(point).unwrap();
            assert!(smt.active_lanes_count >= 10);
            let pruning_utxos = capture_committed_pruning_utxos(&*session, point, !require_promotion);
            let virtual_utxos = session.get_virtual_utxos(None, 4096, false);
            assert!(!virtual_utxos.is_empty() && virtual_utxos.len() < 4096);
            Self {
                selected_child,
                selected_tip,
                finality_point: session.finality_point(),
                virtual_daa_score: session.get_virtual_daa_score(),
                pruning_utxos,
                virtual_utxos,
                smt_commitments: [smt.lanes_root, smt.payload_and_ctx_digest, smt.parent_seq_commit],
                smt_lanes: smt.active_lanes_count,
                shielded_root,
            }
        })
        .await
        .unwrap()
    }
}

#[cfg(feature = "phase6-staging-preview")]
fn assert_pruning_recovery_receiver_is_unpromoted(manager: &ConsensusManager) {
    let active = manager.consensus();
    let session = active.unguarded_session_blocking();
    let genesis = SIMNET_GENESIS.hash;
    assert_eq!(session.pruning_point(), genesis);
    assert_eq!(session.get_headers_selected_tip(), genesis);
    assert_eq!(session.get_sink(), genesis);
    assert!(session.get_pruning_point_utxos(genesis, None, 1, false).unwrap().is_empty());
    assert!(session.get_virtual_utxos(None, 1, false).is_empty());
    assert!(!session.has_verified_staging_promotion().unwrap());
    assert!(!session.supports_verified_staging_import());
}

#[cfg(feature = "phase6-staging-preview")]
async fn mine_pruning_recovery_branch(client: &GrpcClient, miner: &Address, tag: u8, count: usize) -> Hash {
    for _ in 0..count {
        let template = client.get_block_template(miner.clone(), vec![tag]).await.unwrap();
        let result = client.submit_block(template.block, false).await.unwrap();
        assert!(result.report.is_success(), "{result:?}");
    }
    client.get_block_dag_info().await.unwrap().sink
}

#[cfg(feature = "phase6-staging-preview")]
async fn connect_pruning_exporter(client: &GrpcClient, port: u16) {
    client.add_peer(format!("127.0.0.1:{port}").try_into().unwrap(), true).await.unwrap();
    let client = client.clone();
    wait_for(
        50,
        100,
        move || {
            let client = client.clone();
            Box::pin(async move { client.get_connected_peer_info().await.unwrap().peer_info.len() == 1 })
        },
        "reopened receiver did not reconnect to the exporter",
    )
    .await;
}

async fn run_shielded_ibd(
    require_verified: bool,
    interruption: Option<kaspa_consensus_core::api::StagingImportComponent>,
    restart_receiver: bool,
) {
    run_payload_ibd(require_verified, interruption, restart_receiver, IbdPayloadFixture::Original).await;
}

async fn run_payload_ibd(
    require_verified: bool,
    interruption: Option<kaspa_consensus_core::api::StagingImportComponent>,
    restart_receiver: bool,
    fixture: IbdPayloadFixture,
) {
    run_payload_ibd_at(require_verified, interruption, restart_receiver, fixture, None).await;
}

async fn run_payload_ibd_at(
    require_verified: bool,
    interruption: Option<kaspa_consensus_core::api::StagingImportComponent>,
    restart_receiver: bool,
    fixture: IbdPayloadFixture,
    persistent: Option<(PathBuf, bool)>,
) {
    init_allocator_with_default_settings();
    kaspa_core::log::try_init_logger("INFO,kaspa_testing_integration=trace,kaspa_rpc_core=debug");

    let transparent = fixture.uses_transparent_coinbase();
    let params_file = if transparent {
        "testdata/params/transparent_payload_ibd_test_params.json"
    } else {
        "testdata/params/shielded_ibd_sync_test_params.json"
    };
    let override_params_path = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join(params_file);
    let params = load_override_params(&override_params_path);
    assert_eq!(params.shielded_coinbase, !transparent);

    let args = Args {
        simnet: true,
        unsafe_rpc: true,
        enable_unsynced_mining: true,
        disable_upnp: true,
        utxoindex: true,
        override_params_file: Some(override_params_path.to_string_lossy().to_string()),
        ..Default::default()
    };

    #[cfg(feature = "phase6-staging-preview")]
    let args = if fixture.compares_pruning_evidence() { Args { outbound_target: 0, disable_dns_seeding: true, ..args } } else { args };

    let total_fd_limit = 10;
    #[cfg(feature = "phase6-staging-preview")]
    let mut kaspad1 = if let Some((root, _)) = &persistent {
        Daemon::new_persistent_with_args(args.clone(), total_fd_limit, &root.join("sender"))
    } else {
        Daemon::new_random_with_args(args.clone(), total_fd_limit)
    };
    #[cfg(not(feature = "phase6-staging-preview"))]
    let mut kaspad1 = Daemon::new_random_with_args(args.clone(), total_fd_limit);
    let recovering = persistent.as_ref().is_some_and(|(_, crash_child)| !crash_child);
    let rpc_client1 = kaspad1.start().await;

    // A shielded_coinbase network pays the block reward as a coinbase note to the
    // miner's Orchard address, carried as the 43 raw address bytes in the coinbase
    // reward's script_public_key (Version::ShieldedOrchard). A transparent PubKey
    // address here would fail the shielded mint (build_coinbase_mint parses
    // script[..43] as a canonical Orchard address).
    let miner_recipient = kaspa_shielded_core::wallet::address_bytes_from_seed([7u8; 32]).expect("valid orchard address");
    let miner_address = if transparent {
        let key = secp256k1::Keypair::from_seckey_slice(secp256k1::SECP256K1, &[9u8; 32]).unwrap();
        Address::new(kaspad1.network.into(), kaspa_addresses::Version::PubKey, &key.x_only_public_key().0.serialize())
    } else {
        Address::new(kaspad1.network.into(), kaspa_addresses::Version::ShieldedOrchard, &miner_recipient)
    };

    // Phase 1: mine past the pruning depth so the pruning point advances off
    // genesis and past finality_depth (same guard as the SMT sync test: the IBD
    // metadata path only takes the backward chain-walk when pp_blue_score >
    // finality_depth). Every block mints a shielded coinbase note along the way,
    // so the frontier at the pruning point is deep and non-trivial.
    let finality_depth = params.finality_depth();
    let pruning_depth = params.pruning_depth();
    let coinbase_maturity = params.coinbase_maturity();
    let blocks_before_pruning = match fixture {
        IbdPayloadFixture::SpentNullifiers | IbdPayloadFixture::TamperedNullifiers => 300,
        _ => 80,
    };
    let initial_blocks = coinbase_maturity as usize + pruning_depth as usize + blocks_before_pruning;
    #[cfg(feature = "phase6-staging-preview")]
    let mut split_sources = Vec::new();
    for mined in 0..if recovering { 0 } else { initial_blocks } {
        #[cfg(feature = "phase6-staging-preview")]
        if matches!(fixture, IbdPayloadFixture::SpentNullifiers | IbdPayloadFixture::TamperedNullifiers) && mined == 230 {
            submit_ibd_fixture_spend(&kaspad1, &rpc_client1, &params).await;
        }
        #[cfg(feature = "phase6-staging-preview")]
        if transparent && mined >= 80 && (mined - 80).is_multiple_of(50) {
            submit_ibd_fixture_lanes(&rpc_client1, &miner_address, coinbase_maturity).await;
        }
        #[cfg(not(feature = "phase6-staging-preview"))]
        let _ = mined;
        #[cfg(feature = "phase6-staging-preview")]
        if fixture == IbdPayloadFixture::MultiPagePruning && mined == 81 {
            // Use distinct mature rewards between the lane refresh blocks at 80 and 130.
            split_sources = fetch_spendable_utxos(&rpc_client1, miner_address.clone(), coinbase_maturity)
                .await
                .into_iter()
                .filter(|(_, entry)| entry.is_coinbase)
                .take(48)
                .collect();
            assert_eq!(split_sources.len(), 48);
        }
        #[cfg(feature = "phase6-staging-preview")]
        let split_id = match split_sources.pop() {
            Some((outpoint, entry)) => Some(split_pruning_fixture_reward(&rpc_client1, &miner_address, outpoint, entry).await),
            None => None,
        };
        let template = rpc_client1.get_block_template(miner_address.clone(), vec![]).await.unwrap();
        #[cfg(feature = "phase6-staging-preview")]
        if let Some(split_id) = split_id {
            assert!(
                template.block.transactions.iter().any(|tx| Transaction::try_from(tx.clone()).unwrap().id() == split_id),
                "block template omitted the multi-page pruning fixture spend"
            );
        }
        let report = rpc_client1.submit_block(template.block, false).await.unwrap();
        #[cfg(feature = "phase6-staging-preview")]
        if split_id.is_some() {
            assert!(report.report.is_success(), "{report:?}");
        }
        #[cfg(not(feature = "phase6-staging-preview"))]
        let _ = report;
    }

    let mut dag_info = rpc_client1.get_block_dag_info().await.unwrap();
    let mut pruning_point_blue_score = rpc_client1.get_block(dag_info.pruning_point_hash, false).await.unwrap().header.blue_score;
    let mut extra_blocks = 0usize;
    let extra_blocks_limit = finality_depth as usize + 200;
    while (dag_info.pruning_point_hash == SIMNET_GENESIS.hash || pruning_point_blue_score <= finality_depth)
        && extra_blocks < extra_blocks_limit
    {
        #[cfg(feature = "phase6-staging-preview")]
        if transparent && extra_blocks.is_multiple_of(50) {
            submit_ibd_fixture_lanes(&rpc_client1, &miner_address, coinbase_maturity).await;
        }
        let template = rpc_client1.get_block_template(miner_address.clone(), vec![]).await.unwrap();
        rpc_client1.submit_block(template.block, false).await.unwrap();
        extra_blocks += 1;
        dag_info = rpc_client1.get_block_dag_info().await.unwrap();
        pruning_point_blue_score = rpc_client1.get_block(dag_info.pruning_point_hash, false).await.unwrap().header.blue_score;
    }
    assert_ne!(dag_info.pruning_point_hash, SIMNET_GENESIS.hash, "syncer pruning point did not advance off genesis");
    assert!(
        pruning_point_blue_score > finality_depth,
        "syncer pruning point did not advance past finality depth: pp_bs={pruning_point_blue_score}, finality_depth={finality_depth}"
    );

    let target_daa_score = rpc_client1.get_server_info().await.unwrap().virtual_daa_score;
    let target_pruning_point = dag_info.pruning_point_hash;

    // The syncer's shielded frontier at the pruning point: this is exactly what the
    // syncee must reproduce from the streamed metadata. Assert it is non-trivial so
    // the test can't pass vacuously against an empty tree.
    let syncer_tree = if params.shielded_coinbase {
        let tree = rpc_client1.get_shielded_tree_state(Some(target_pruning_point)).await.unwrap();
        assert!(tree.size > 0, "shielded fixture has no committed notes");
        Some(tree)
    } else {
        None
    };
    #[cfg(feature = "phase6-staging-preview")]
    let expected_nullifiers = if matches!(fixture, IbdPayloadFixture::SpentNullifiers | IbdPayloadFixture::TamperedNullifiers) {
        let service = kaspad1.core.find(ConsensusManager::IDENT).unwrap();
        let manager = Arc::downcast::<ConsensusManager>(service.into_any_arc()).unwrap();
        let active = manager.consensus();
        let session = active.unguarded_session_blocking();
        let metadata = session.get_pruning_point_shielded_metadata(target_pruning_point).unwrap().unwrap();
        assert!(metadata.nullifier_count > 0, "the real spend did not enter the pruning-point state");
        let mut nullifiers = session
            .open_pruning_point_shielded_nullifier_stream(target_pruning_point)
            .unwrap()
            .collect::<Result<Vec<_>, _>>()
            .unwrap();
        assert_eq!(nullifiers.len() as u64, metadata.nullifier_count);
        nullifiers.sort_unstable();
        Some(nullifiers)
    } else {
        None
    };
    if fixture == IbdPayloadFixture::Transparent {
        let service = kaspad1.core.find(ConsensusManager::IDENT).unwrap();
        let manager = Arc::downcast::<ConsensusManager>(service.into_any_arc()).unwrap();
        tokio::task::spawn_blocking(move || {
            let active = manager.consensus();
            let session = active.unguarded_session_blocking();
            let metadata = session.get_pruning_point_smt_metadata(target_pruning_point).unwrap();
            assert!(metadata.active_lanes_count >= 10, "fixture lanes fell outside the pruning-point finality window");
            capture_committed_pruning_utxos(&*session, target_pruning_point, true);
        })
        .await
        .unwrap();
    }

    #[cfg(feature = "phase6-staging-preview")]
    let exporter_evidence = if fixture.compares_pruning_evidence() {
        let evidence = PruningRecoveryEvidence::capture(&kaspad1, target_pruning_point, false).await;
        if fixture == IbdPayloadFixture::MultiPagePruning {
            // The receiver pauses immediately after committing its first nonempty page.
            let rows = evidence.pruning_utxos.len();
            assert!(rows > 1_000, "fixture must span multiple pruning UTXO wire pages, found {rows} rows");
            kaspa_core::info!("Multi-page pruning recovery fixture captured {rows} committed UTXOs");
            if let Some((root, false)) = &persistent {
                assert_eq!(
                    std::fs::read_to_string(root.join("payload-written")).unwrap(),
                    target_pruning_point.to_string(),
                    "exporter moved to another pruning point after process exit"
                );
            }
        }
        Some(evidence)
    } else {
        None
    };

    // Phase 2: bring up the syncee and connect it to the syncer.
    #[cfg(feature = "phase6-staging-preview")]
    let mut kaspad2 = if let Some((root, _)) = &persistent {
        let daemon = Daemon::new_persistent_with_args(args, total_fd_limit, &root.join("receiver"));
        if recovering {
            let service = daemon.core.find(ConsensusManager::IDENT).unwrap();
            let manager = Arc::downcast::<ConsensusManager>(service.into_any_arc()).unwrap();
            assert!(!manager.is_staging_import_pending(), "restart resurrected a worker reservation");
            assert_pruning_recovery_receiver_is_unpromoted(&manager);
        }
        daemon
    } else {
        Daemon::new_random_with_args(args, total_fd_limit)
    };
    #[cfg(not(feature = "phase6-staging-preview"))]
    let mut kaspad2 = Daemon::new_random_with_args(args, total_fd_limit);
    let rpc_client2 = kaspad2.start().await;

    #[cfg(feature = "phase6-staging-preview")]
    let retained_proof = if require_verified {
        let service = kaspad1.core.find(ConsensusManager::IDENT).unwrap();
        let manager = Arc::downcast::<ConsensusManager>(service.into_any_arc()).unwrap();
        let source = manager.consensus();
        let (proof, metadata) = tokio::task::spawn_blocking(move || {
            let session = source.unguarded_session_blocking();
            let tip = session.get_header(session.get_headers_selected_tip()).unwrap();
            let proof = if fixture.compares_pruning_evidence() {
                let proof = session.get_pruning_point_proof();
                assert_eq!(proof[0].last().unwrap().hash, target_pruning_point);
                proof
            } else {
                session.get_staging_pruning_point_proof()
            };
            ((*proof).clone(), kaspa_consensus_core::pruning::PruningProofMetadata::new(tip.blue_work))
        })
        .await
        .unwrap();
        let service = kaspad2.core.find(ConsensusManager::IDENT).unwrap();
        let manager = Arc::downcast::<ConsensusManager>(service.into_any_arc()).unwrap();
        let defender = manager.consensus();
        let receipt = tokio::task::spawn_blocking(move || {
            let session = defender.unguarded_session_blocking();
            let receipt = session.validate_staging_pruning_proof(proof.clone(), &metadata).unwrap();
            assert!(
                matches!(
                    session.begin_verified_staging_import(receipt),
                    Err(kaspa_consensus_core::api::StagingPromotionError::Unsupported)
                ),
                "ordinary active receiver admitted a verified proof before IBD"
            );
            assert!(!session.supports_verified_staging_import());
            session.validate_staging_pruning_proof(proof, &metadata).unwrap()
        })
        .await
        .unwrap();
        Some(receipt)
    } else {
        None
    };

    #[cfg(feature = "phase6-staging-preview")]
    let mut tamper = (fixture == IbdPayloadFixture::TamperedNullifiers)
        .then(kaspa_p2p_flows::ibd::import_interruption::tamper_next_nullifier_payload);

    #[cfg(feature = "phase6-staging-preview")]
    let mut pause = interruption.map(|component| {
        if fixture == IbdPayloadFixture::Original {
            kaspa_p2p_flows::ibd::import_interruption::pause_transfer(component)
        } else {
            kaspa_p2p_flows::ibd::import_interruption::pause_after_payload(component)
        }
    });
    #[cfg(not(feature = "phase6-staging-preview"))]
    let _ = (interruption, restart_receiver);

    let permanent_peer = interruption.is_none() && fixture != IbdPayloadFixture::TamperedNullifiers;
    #[cfg(feature = "phase6-staging-preview")]
    let permanent_peer = permanent_peer && fixture != IbdPayloadFixture::DescendantRecovery && !fixture.compares_pruning_evidence();
    rpc_client2.add_peer(format!("127.0.0.1:{}", kaspad1.p2p_port).try_into().unwrap(), permanent_peer).await.unwrap();
    let check_client = rpc_client2.clone();
    wait_for(
        50,
        40,
        move || {
            let client = check_client.clone();
            Box::pin(async move { client.get_connected_peer_info().await.unwrap().peer_info.len() == 1 })
        },
        "the nodes did not connect to each other",
    )
    .await;

    #[cfg(feature = "phase6-staging-preview")]
    let rpc_client2 = if let Some(mut tamper) = tamper.take() {
        let mut client = rpc_client2;
        tokio::time::timeout(Duration::from_secs(30), tamper.wait_until_ready()).await.expect("no nonempty nullifier frame");
        let service = kaspad2.core.find(ConsensusManager::IDENT).unwrap();
        let manager = Arc::downcast::<ConsensusManager>(service.into_any_arc()).unwrap();
        assert!(manager.is_staging_import_pending(), "tampered transfer lost its reservation before verification");
        assert_eq!(client.get_block_dag_info().await.unwrap().pruning_point_hash, SIMNET_GENESIS.hash);
        tamper.release();
        tokio::time::timeout(Duration::from_secs(30), async {
            while tamper.rejection().is_none() {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .expect("receiver did not reject the altered nullifier set");
        let rejection = tamper.rejection().unwrap();
        assert!(rejection.contains("does not reproduce the committed accumulator"), "unexpected rejection: {rejection}");
        let drain_manager = manager.clone();
        wait_for(
            50,
            200,
            move || {
                let manager = drain_manager.clone();
                Box::pin(async move { !manager.is_staging_import_pending() })
            },
            "rejected shielded importer did not drain",
        )
        .await;
        let active = manager.consensus();
        assert_eq!(active.unguarded_session_blocking().pruning_point(), SIMNET_GENESIS.hash);
        assert!(!active.unguarded_session_blocking().has_verified_staging_promotion().unwrap());
        assert!(!active.unguarded_session_blocking().supports_verified_staging_import());
        drop(active);
        drop(manager);
        client.ban("127.0.0.1".parse().unwrap()).await.unwrap();
        drop(tamper);
        if restart_receiver {
            client.disconnect().await.unwrap();
            drop(client);
            kaspad2 = kaspad2.restart(total_fd_limit);
            let service = kaspad2.core.find(ConsensusManager::IDENT).unwrap();
            let manager = Arc::downcast::<ConsensusManager>(service.into_any_arc()).unwrap();
            let active = manager.consensus();
            assert_eq!(active.unguarded_session_blocking().pruning_point(), SIMNET_GENESIS.hash);
            assert!(!active.unguarded_session_blocking().has_verified_staging_promotion().unwrap());
            assert!(!active.unguarded_session_blocking().supports_verified_staging_import());
            assert!(!manager.is_staging_import_pending());
            drop(active);
            drop(manager);
            client = kaspad2.start().await;
        }
        let peer_ip = "127.0.0.1".parse().unwrap();
        if client.get_peer_addresses().await.unwrap().banned_addresses.contains(&peer_ip) {
            client.unban(peer_ip).await.unwrap();
        }
        client.add_peer(format!("127.0.0.1:{}", kaspad1.p2p_port).try_into().unwrap(), true).await.unwrap();
        client
    } else {
        rpc_client2
    };

    #[cfg(feature = "phase6-staging-preview")]
    let rpc_client2 = if let Some(mut pause) = pause.take() {
        let mut rpc_client2 = rpc_client2;
        tokio::time::timeout(Duration::from_secs(30), pause.wait_until_paused()).await.expect("state transfer did not reach the gate");
        let service = kaspad2.core.find(ConsensusManager::IDENT).unwrap();
        let manager = Arc::downcast::<ConsensusManager>(service.into_any_arc()).unwrap();
        assert!(manager.is_staging_import_pending(), "receiver released its reservation during the transfer");
        assert!(!manager.consensus().unguarded_session_blocking().supports_verified_staging_import());
        assert_eq!(rpc_client2.get_block_dag_info().await.unwrap().pruning_point_hash, SIMNET_GENESIS.hash);
        if exporter_evidence.is_some() {
            assert_pruning_recovery_receiver_is_unpromoted(&manager);
        }
        if let Some((root, true)) = &persistent {
            // The parent kills this process while its real writer/continuation
            // is paused. No daemon shutdown or RocksDB close runs in the child.
            let checkpoint = root.join("payload-writing");
            std::fs::write(&checkpoint, target_pruning_point.to_string()).unwrap();
            std::fs::rename(checkpoint, root.join("payload-written")).unwrap();
            std::future::pending::<()>().await;
            unreachable!();
        }

        rpc_client2.ban("127.0.0.1".parse().unwrap()).await.unwrap();
        // SMT still has a blocked native writer. Other components have
        // completed their atomic write and may already finish cancellation.
        if fixture != IbdPayloadFixture::Original && interruption == Some(kaspa_consensus_core::api::StagingImportComponent::Smt) {
            assert!(manager.is_staging_import_pending(), "disconnect released authority before the native writer");
        }
        pause.release();
        drop(pause);
        let drain_manager = manager.clone();
        wait_for(
            50,
            200,
            move || {
                let manager = drain_manager.clone();
                Box::pin(async move { !manager.is_staging_import_pending() })
            },
            "cancelled peer import did not drain and release its reservation",
        )
        .await;
        assert!(!manager.consensus().unguarded_session_blocking().supports_verified_staging_import());
        assert_eq!(rpc_client2.get_block_dag_info().await.unwrap().pruning_point_hash, SIMNET_GENESIS.hash);
        drop(manager);

        if restart_receiver {
            rpc_client2.disconnect().await.unwrap();
            drop(rpc_client2);
            kaspad2 = kaspad2.restart(total_fd_limit);
            let service = kaspad2.core.find(ConsensusManager::IDENT).unwrap();
            let manager = Arc::downcast::<ConsensusManager>(service.into_any_arc()).unwrap();
            assert!(!manager.is_staging_import_pending());
            if exporter_evidence.is_some() {
                assert_pruning_recovery_receiver_is_unpromoted(&manager);
            } else {
                let active = manager.consensus();
                let session = active.unguarded_session_blocking();
                assert_eq!(session.pruning_point(), SIMNET_GENESIS.hash);
                assert!(!session.supports_verified_staging_import());
                assert!(!session.has_verified_staging_promotion().unwrap());
            }
            drop(manager);
            rpc_client2 = kaspad2.start().await;
            if exporter_evidence.is_some() {
                assert!(rpc_client2.get_connected_peer_info().await.unwrap().peer_info.is_empty());
            }
        }
        let peer_ip = "127.0.0.1".parse().unwrap();
        if rpc_client2.get_peer_addresses().await.unwrap().banned_addresses.contains(&peer_ip) {
            rpc_client2.unban(peer_ip).await.unwrap();
        }
        rpc_client2.add_peer(format!("127.0.0.1:{}", kaspad1.p2p_port).try_into().unwrap(), true).await.unwrap();
        rpc_client2
    } else {
        rpc_client2
    };

    // Phase 3: wait for IBD (including the shielded-state stream) to complete.
    let sync_check = rpc_client2.clone();
    wait_for(
        100,
        600,
        move || {
            let client = sync_check.clone();
            Box::pin(async move {
                let server_info = client.get_server_info().await.unwrap();
                if server_info.virtual_daa_score < target_daa_score {
                    return false;
                }
                client.get_block_dag_info().await.unwrap().pruning_point_hash == target_pruning_point
            })
        },
        "syncee did not complete shielded-era IBD within timeout (suspected sync_new_shielded_state stall or shielded wedge)",
    )
    .await;

    if require_verified {
        let service = kaspad2.core.find(ConsensusManager::IDENT).unwrap();
        let manager = Arc::downcast::<ConsensusManager>(service.into_any_arc()).unwrap();
        let active = manager.consensus();
        let session = active.unguarded_session_blocking();
        assert!(session.has_verified_staging_promotion().unwrap(), "IBD did not commit a verified promotion record");
        assert!(!session.supports_verified_staging_import(), "active consensus retained the staging receiver role");
        #[cfg(feature = "phase6-staging-preview")]
        if let Some(receipt) = retained_proof {
            assert!(
                matches!(
                    session.begin_verified_staging_import(receipt),
                    Err(kaspa_consensus_core::api::StagingPromotionError::Unsupported)
                ),
                "activated receiver admitted the retained authenticated proof"
            );
            assert!(session.has_verified_staging_promotion().unwrap(), "rejected admission changed the promotion record");
            assert!(!session.supports_verified_staging_import(), "rejected admission reopened the staging role");
        }
    }

    // Assertion 2: the seeded frontier byte-matches the syncer's at the pruning point.
    if let Some(syncer_tree) = syncer_tree {
        let syncee_tree = rpc_client2.get_shielded_tree_state(Some(target_pruning_point)).await.unwrap();
        assert_eq!(syncee_tree.size, syncer_tree.size, "syncee shielded frontier size differs");
        assert_eq!(syncee_tree.leaf, syncer_tree.leaf, "syncee shielded frontier leaf differs");
        assert_eq!(syncee_tree.ommers, syncer_tree.ommers, "syncee shielded frontier ommers differ");
    }
    #[cfg(feature = "phase6-staging-preview")]
    if let Some(expected) = expected_nullifiers {
        let service = kaspad2.core.find(ConsensusManager::IDENT).unwrap();
        let manager = Arc::downcast::<ConsensusManager>(service.into_any_arc()).unwrap();
        let active = manager.consensus();
        let mut actual = active
            .unguarded_session_blocking()
            .open_pruning_point_shielded_nullifier_stream(target_pruning_point)
            .unwrap()
            .collect::<Result<Vec<_>, _>>()
            .unwrap();
        actual.sort_unstable();
        assert_eq!(actual, expected, "retry failed to import the authenticated spent-nullifier set");
    }

    #[cfg(feature = "phase6-staging-preview")]
    if fixture == IbdPayloadFixture::DescendantRecovery {
        use kaspa_consensus_core::blockstatus::BlockStatus::StatusUTXOValid;

        let peer_ip = "127.0.0.1".parse().unwrap();
        rpc_client2.ban(peer_ip).await.unwrap();
        let disconnected = rpc_client2.clone();
        wait_for(
            50,
            100,
            move || {
                let client = disconnected.clone();
                Box::pin(async move { client.get_connected_peer_info().await.unwrap().peer_info.is_empty() })
            },
            "receiver did not disconnect before the recovery gap",
        )
        .await;

        let service = kaspad2.core.find(ConsensusManager::IDENT).unwrap();
        let manager = Arc::downcast::<ConsensusManager>(service.into_any_arc()).unwrap();
        {
            let active = manager.consensus();
            let session = active.unguarded_session_blocking();
            assert_eq!(session.get_sink(), session.get_headers_selected_tip());
            assert_ne!(session.get_sink(), target_pruning_point);
            session.set_pruning_shielded_stable_flag(false);
            assert!(!session.is_pruning_shielded_stable());
        }
        // Exceed the relay orphan lookup depth while the receiver has no peers.
        for _ in 0..20 {
            let template = rpc_client1.get_block_template(miner_address.clone(), vec![]).await.unwrap();
            rpc_client1.submit_block(template.block, false).await.unwrap();
        }
        let gap_target = rpc_client1.get_server_info().await.unwrap().virtual_daa_score;
        let service = kaspad1.core.find(ConsensusManager::IDENT).unwrap();
        let sender = Arc::downcast::<ConsensusManager>(service.into_any_arc()).unwrap();
        let gap_tip = sender.consensus().unguarded_session_blocking().get_sink();
        rpc_client2.unban(peer_ip).await.unwrap();
        rpc_client2.add_peer(format!("127.0.0.1:{}", kaspad1.p2p_port).try_into().unwrap(), true).await.unwrap();
        let connected = rpc_client2.clone();
        wait_for(
            50,
            100,
            move || {
                let client = connected.clone();
                Box::pin(async move { client.get_connected_peer_info().await.unwrap().peer_info.len() == 1 })
            },
            "receiver did not reconnect to the recovery peer",
        )
        .await;
        let template = rpc_client1.get_block_template(miner_address.clone(), vec![]).await.unwrap();
        rpc_client1.submit_block(template.block, false).await.unwrap();
        let recovering_node = rpc_client2.clone();
        wait_for(
            100,
            300,
            move || {
                let client = recovering_node.clone();
                Box::pin(async move { client.get_server_info().await.unwrap().virtual_daa_score >= gap_target })
            },
            "receiver could not reconcile shielded readiness and sync descendant bodies",
        )
        .await;
        let active = manager.consensus();
        let session = active.unguarded_session_blocking();
        assert_eq!(session.get_block_status(gap_tip), Some(StatusUTXOValid));
        assert!(session.is_pruning_shielded_stable());
        assert!(session.has_verified_staging_promotion().unwrap());
        assert!(!session.supports_verified_staging_import());
    }

    #[cfg(feature = "phase6-staging-preview")]
    let rpc_client2 = if let Some(expected) = exporter_evidence {
        let imported = PruningRecoveryEvidence::capture(&kaspad2, target_pruning_point, true).await;
        assert_eq!(imported, expected, "verified import did not reproduce the exporter's evidence");
        rpc_client2.disconnect().await.unwrap();
        drop(rpc_client2);
        kaspad2 = kaspad2.restart(total_fd_limit);

        // Compare reopened RocksDB state before starting networking.
        let reopened = PruningRecoveryEvidence::capture(&kaspad2, target_pruning_point, true).await;
        assert_eq!(reopened, expected, "reopened receiver differs from the exporter");
        let client = kaspad2.start().await;
        assert!(client.get_connected_peer_info().await.unwrap().peer_info.is_empty());
        let displaced = mine_pruning_recovery_branch(&client, &miner_address, 1, 3).await;
        let replacement = mine_pruning_recovery_branch(&rpc_client1, &miner_address, 2, 20).await;
        assert_ne!(displaced, expected.selected_tip);
        assert_ne!(replacement, displaced);
        assert_eq!(client.get_block_dag_info().await.unwrap().pruning_point_hash, target_pruning_point);
        assert_eq!(rpc_client1.get_block_dag_info().await.unwrap().pruning_point_hash, target_pruning_point);
        connect_pruning_exporter(&client, kaspad1.p2p_port).await;

        let announced = mine_pruning_recovery_branch(&rpc_client1, &miner_address, 2, 1).await;
        let convergence = client.clone();
        wait_for(
            50,
            1200,
            move || {
                let client = convergence.clone();
                Box::pin(async move {
                    let sink = client.get_block_dag_info().await.unwrap().sink;
                    sink == replacement || sink == announced
                })
            },
            "reopened receiver did not select the replacement branch",
        )
        .await;
        let service = kaspad2.core.find(ConsensusManager::IDENT).unwrap();
        let manager = Arc::downcast::<ConsensusManager>(service.into_any_arc()).unwrap();
        let prior_finality_point = expected.finality_point;
        tokio::task::spawn_blocking(move || {
            use kaspa_consensus_core::blockstatus::BlockStatus::StatusUTXOValid;

            let active = manager.consensus();
            let session = active.unguarded_session_blocking();
            assert_eq!(session.get_block_status(replacement), Some(StatusUTXOValid));
            let change = session.get_virtual_chain_from_block(displaced, None).unwrap();
            assert_eq!(change.removed.len(), 3);
            assert!(change.removed.contains(&displaced));
            assert!(change.added.contains(&replacement));
            assert!(session.is_chain_ancestor_of(prior_finality_point, replacement).unwrap());
            assert_eq!(session.pruning_point(), target_pruning_point);
        })
        .await
        .unwrap();

        // Mine from the rejoined node to make both peers converge on one exact
        // tip and compare the resulting committed view against the common point.
        let converged = mine_pruning_recovery_branch(&client, &miner_address, 1, 2).await;
        let convergence = rpc_client1.clone();
        wait_for(
            50,
            1200,
            move || {
                let client = convergence.clone();
                Box::pin(async move { client.get_block_dag_info().await.unwrap().sink == converged })
            },
            "exporter did not converge on the receiver's post-reorganization tip",
        )
        .await;
        let imported = PruningRecoveryEvidence::capture(&kaspad2, target_pruning_point, true).await;
        let exporter = PruningRecoveryEvidence::capture(&kaspad1, target_pruning_point, false).await;
        assert_eq!(imported, exporter, "exporter and receiver disagree after the reorganization");
        assert_eq!(imported.selected_child, expected.selected_child);
        assert_eq!(imported.pruning_utxos, expected.pruning_utxos);
        assert_eq!(imported.smt_commitments, expected.smt_commitments);
        assert_eq!(imported.smt_lanes, expected.smt_lanes);
        assert_eq!(imported.shielded_root, expected.shielded_root);

        // Reopen the post-reorg receiver without peers so IBD cannot repair its state.
        client.disconnect().await.unwrap();
        drop(client);
        kaspad2 = kaspad2.restart(total_fd_limit);
        let reopened = PruningRecoveryEvidence::capture(&kaspad2, target_pruning_point, true).await;
        assert_eq!(reopened, imported, "reopened receiver lost the committed post-reorganization state");
        let client = kaspad2.start().await;
        connect_pruning_exporter(&client, kaspad1.p2p_port).await;
        client
    } else {
        rpc_client2
    };

    // Phase 4 / assertion 3: mine finality_depth + buffer blocks on the syncer and
    // assert the syncee accepts them. Each carries a #24 coinbase commitment to its
    // parent's shielded_state_root; the syncee can only validate them by recomputing
    // shielded state forward from the *seeded* pruning-point frontier. If the seed
    // were missing or wrong, virtual would wedge here and the score never advances.
    let post_ibd_blocks = finality_depth as usize + 30;
    for _ in 0..post_ibd_blocks {
        let template = rpc_client1.get_block_template(miner_address.clone(), vec![]).await.unwrap();
        rpc_client1.submit_block(template.block, false).await.unwrap();
    }

    let post_ibd_target_score = rpc_client1.get_server_info().await.unwrap().virtual_daa_score;
    let post_ibd_target_pp = rpc_client1.get_block_dag_info().await.unwrap().pruning_point_hash;
    let post_ibd_check = rpc_client2.clone();
    wait_for(
        100,
        600,
        move || {
            let client = post_ibd_check.clone();
            Box::pin(async move {
                let server_info = client.get_server_info().await.unwrap();
                if server_info.virtual_daa_score < post_ibd_target_score {
                    return false;
                }
                client.get_block_dag_info().await.unwrap().pruning_point_hash == post_ibd_target_pp
            })
        },
        "syncee did not accept post-IBD blocks (suspected shielded wedge: seeded state cannot revalidate #24 commitments)",
    )
    .await;

    rpc_client1.disconnect().await.unwrap();
    rpc_client2.disconnect().await.unwrap();
    kaspad1.shutdown();
    kaspad2.shutdown();
}

#[cfg(feature = "phase6-staging-preview")]
async fn submit_ibd_fixture_spend(daemon: &Daemon, rpc: &GrpcClient, params: &Params) {
    let service = daemon.core.find(ConsensusManager::IDENT).unwrap();
    let manager = Arc::downcast::<ConsensusManager>(service.into_any_arc()).unwrap();
    let active = manager.consensus();
    let anchor_depth = params.shielded_anchor_depth() as usize + 5;
    let seed_activation = params.shielded_coinbase_seed_activation;
    let transaction = tokio::task::spawn_blocking(move || {
        let session = active.unguarded_session_blocking();
        let chain = session.get_shielded_chain_range(SIMNET_GENESIS.hash, 1000).unwrap().unwrap();
        assert!(chain.len() > anchor_depth + 10);
        let mut account = kaspa_shielded_core::ShieldedAccount::from_seed([7u8; 32]).unwrap();
        for hash in chain.iter().take(chain.len() - anchor_depth) {
            let data = session.get_shielded_chain_block_data(*hash).unwrap();
            assert!(data.accepted_actions.is_empty(), "fixture must start before its first spend");
            let mut notes = Vec::new();
            for (index, (script, value)) in data.coinbase_outputs.iter().enumerate() {
                let recipient: [u8; 43] = script[..43].try_into().unwrap();
                let mut seed = Vec::new();
                if seed_activation.is_active(data.daa_score) {
                    seed.extend_from_slice(&hash.as_bytes());
                }
                seed.extend_from_slice(&data.coinbase_txid.as_bytes());
                seed.extend_from_slice(&(index as u32).to_le_bytes());
                notes.push((kaspa_shielded_core::coinbase::derive_coinbase_note_desc(recipient, &seed), *value));
            }
            account.ingest_block(&notes, &[]);
        }
        assert!(account.balance() > 11_000_000);
        let recipient =
            kaspa_shielded_core::ShieldedAccount::from_seed([8u8; 32]).unwrap().receiving_address(kaspa_addresses::Prefix::Simnet);
        let mut transaction =
            Transaction::new(kaspa_consensus_core::tx::TX_VERSION_SHIELDED, vec![], vec![], 0, SUBNETWORK_ID_NATIVE, 0, vec![]);
        transaction.payload = account
            .create_payment(
                &recipient,
                1_000_000,
                10_000_000,
                &SIMNET_GENESIS.hash.as_bytes(),
                &transaction.shielded_sighash_context(),
            )
            .expect("a valid matured Orchard note must produce a real payment");
        transaction.finalize();
        transaction
    })
    .await
    .unwrap();
    rpc.submit_transaction((&transaction).into(), false).await.expect("real Orchard spend must pass production admission");
}

// The following test runtime parameters are required for a graceful shutdown of the gRPC server
#[tokio::test(flavor = "multi_thread", worker_threads = 1)]
async fn daemon_cleaning_test() {
    init_allocator_with_default_settings();
    kaspa_core::log::try_init_logger("info,kaspa_grpc_core=trace,kaspa_grpc_server=trace,kaspa_grpc_client=trace,kaspa_core=trace");
    let args = Args { devnet: true, ..Default::default() };
    let consensus_manager;
    let async_runtime;
    let core;
    {
        let total_fd_limit = 10;
        let mut kaspad1 = Daemon::new_random_with_args(args, total_fd_limit);
        let dyn_consensus_manager = kaspad1.core.find(ConsensusManager::IDENT).unwrap();
        let dyn_async_runtime = kaspad1.core.find(AsyncRuntime::IDENT).unwrap();
        consensus_manager = Arc::downgrade(&Arc::downcast::<ConsensusManager>(dyn_consensus_manager.into_any_arc()).unwrap());
        async_runtime = Arc::downgrade(&Arc::downcast::<AsyncRuntime>(dyn_async_runtime.into_any_arc()).unwrap());
        core = Arc::downgrade(&kaspad1.core);

        let rpc_client1 = kaspad1.start().await;
        rpc_client1.disconnect().await.unwrap();
        drop(rpc_client1);
        kaspad1.shutdown();
    }
    tokio::time::sleep(Duration::from_millis(200)).await;

    assert_eq!(consensus_manager.strong_count(), 0);
    assert_eq!(async_runtime.strong_count(), 0);
    assert_eq!(core.strong_count(), 0);
}

/// Owner decision H-2 V2 (isolated Simnet experiment): a genuinely fresh pruned
/// receiver obtains the pruning point's issuance state through P2P IBD, refuses it
/// from dishonest syncers, and then keeps validating V2 blocks.
///
/// Run: `cargo nextest run -p kaspa-testing-integration --features
/// h2-simnet-issuance-v2-experiment daemon_h2_v2_fresh_pruned_receiver`.
#[cfg(feature = "h2-simnet-issuance-v2-experiment")]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn daemon_h2_v2_fresh_pruned_receiver_imports_authenticated_issuance_state() {
    use kaspa_p2p_flows::v10::request_pruning_point_issuance_state::{
        FORGE_FLIP, FORGE_MODE, FORGE_NONE, FORGE_TRAILING, FORGE_WITHHOLD,
    };
    use std::sync::atomic::Ordering;

    init_allocator_with_default_settings();
    kaspa_core::log::try_init_logger("INFO,kaspa_testing_integration=trace");
    FORGE_MODE.store(FORGE_NONE, Ordering::SeqCst);

    let override_params_path = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("testdata/params/seqcommit_sync_test_params.json");
    let params = load_override_params(&override_params_path);
    let args = Args {
        simnet: true,
        unsafe_rpc: true,
        enable_unsynced_mining: true,
        disable_upnp: true,
        override_params_file: Some(override_params_path.to_string_lossy().to_string()),
        simnet_issuance_v2_experiment: true,
        ..Default::default()
    };
    let total_fd_limit = 10;

    // Syncer: mine V2 blocks (the template carries the field) until the pruning point
    // has moved well off genesis.
    let mut syncer = Daemon::new_random_with_args(args.clone(), total_fd_limit);
    let syncer_rpc = syncer.start().await;
    let (_, miner_pk) = secp256k1::generate_keypair(&mut thread_rng());
    let miner_address =
        Address::new(syncer.network.into(), kaspa_addresses::Version::PubKey, &miner_pk.x_only_public_key().0.serialize());
    let mine = |count: usize| {
        let rpc = syncer_rpc.clone();
        let address = miner_address.clone();
        async move {
            for _ in 0..count {
                let template = rpc.get_block_template(address.clone(), vec![]).await.unwrap();
                rpc.submit_block(template.block, false).await.unwrap();
            }
        }
    };
    let limit = (params.pruning_depth() + 2 * params.finality_depth()) as usize + 200;
    let mut mined = 0;
    while syncer_rpc.get_block_dag_info().await.unwrap().pruning_point_hash == SIMNET_GENESIS.hash {
        assert!(mined < limit, "syncer pruning point did not advance");
        mine(10).await;
        mined += 10;
    }
    mine(20).await;
    let syncer_info = syncer_rpc.get_block_dag_info().await.unwrap();
    let target_daa = syncer_rpc.get_server_info().await.unwrap().virtual_daa_score;
    assert_ne!(syncer_info.pruning_point_hash, SIMNET_GENESIS.hash);

    // Fresh receiver.
    let mut receiver = Daemon::new_random_with_args(args.clone(), total_fd_limit);
    let receiver_rpc = receiver.start().await;

    // Dishonest syncer: every mode must leave the receiver without a usable
    // pruning-point import (it may keep the PoW-checked headers, as for any failed
    // UTXO import) and without having validated anything above it.
    for (mode, name) in [(FORGE_FLIP, "flipped history root"), (FORGE_WITHHOLD, "withheld state"), (FORGE_TRAILING, "trailing bytes")]
    {
        FORGE_MODE.store(mode, Ordering::SeqCst);
        receiver_rpc.add_peer(format!("127.0.0.1:{}", syncer.p2p_port).try_into().unwrap(), false).await.unwrap();
        tokio::time::sleep(Duration::from_secs(8)).await;
        assert!(
            receiver_rpc.get_server_info().await.unwrap().virtual_daa_score < target_daa,
            "{name}: the receiver must not complete IBD from a dishonest syncer"
        );
        for peer in receiver_rpc.get_connected_peer_info().await.unwrap().peer_info {
            let _ = receiver_rpc.ban(peer.address.ip).await;
            let _ = receiver_rpc.unban(peer.address.ip).await;
        }
    }

    // Honest syncer: the receiver imports the pruning point with its authenticated
    // issuance state and catches up.
    FORGE_MODE.store(FORGE_NONE, Ordering::SeqCst);
    receiver_rpc.add_peer(format!("127.0.0.1:{}", syncer.p2p_port).try_into().unwrap(), true).await.unwrap();
    let check = receiver_rpc.clone();
    wait_for(
        200,
        300,
        move || {
            let client = check.clone();
            Box::pin(async move { client.get_server_info().await.unwrap().virtual_daa_score >= target_daa })
        },
        "receiver did not complete IBD from the honest syncer",
    )
    .await;
    let receiver_info = receiver_rpc.get_block_dag_info().await.unwrap();
    assert_ne!(receiver_info.pruning_point_hash, SIMNET_GENESIS.hash, "the receiver is a genuinely pruned node");
    assert_eq!(receiver_info.pruning_point_hash, syncer_info.pruning_point_hash);

    // New V2 blocks above the imported pruning point are validated (a missing
    // issuance anchor would fail-stop the receiver here).
    mine(15).await;
    let sink = syncer_rpc.get_block_dag_info().await.unwrap().sink;
    let check = receiver_rpc.clone();
    wait_for(
        200,
        150,
        move || {
            let client = check.clone();
            Box::pin(async move { client.get_block_dag_info().await.unwrap().sink == sink })
        },
        "receiver did not follow new V2 blocks",
    )
    .await;

    syncer_rpc.disconnect().await.unwrap();
    receiver_rpc.disconnect().await.unwrap();
    syncer.shutdown();
    receiver.shutdown();
}

/// Isolated unified Simnet candidate (TEST ONLY): two `kaspad` nodes started with
/// `--unified-simnet-candidate` mine past the 1,500-unit Bootstrap with the finite schedule
/// (ordinal rule from genesis) and the mandatory H-2 V2 issuance state. Checks that issuance
/// equals the 29B schedule prefix exactly, that the development share is 10 % while no KRN can
/// qualify (KRN registration format R1 is undecided, so the Community Fund receives nothing),
/// that a fresh pruned candidate node imports the issuance state over P2P and ends with the same
/// supply, and that a plain Simnet node does not follow the candidate chain.
///
/// Run: `cargo nextest run -p kaspa-testing-integration --features unified-simnet-candidate
/// daemon_unified_simnet_candidate`.
#[cfg(feature = "unified-simnet-candidate")]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn daemon_unified_simnet_candidate_issues_the_schedule_and_syncs() {
    use kaspa_consensus::processes::emission_candidate::cumulative_kazmi;

    init_allocator_with_default_settings();
    kaspa_core::log::try_init_logger("INFO,kaspa_testing_integration=trace");

    let override_params_path = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("testdata/params/seqcommit_sync_test_params.json");
    let key_address = |network: kaspa_consensus_core::network::NetworkId| {
        let (_, pk) = secp256k1::generate_keypair(&mut thread_rng());
        Address::new(network.into(), kaspa_addresses::Version::PubKey, &pk.x_only_public_key().0.serialize())
    };
    let network = Args { simnet: true, ..Default::default() }.network();
    let (developer, community, miner) = (key_address(network), key_address(network), key_address(network));
    let plain = Args {
        simnet: true,
        unsafe_rpc: true,
        enable_unsynced_mining: true,
        disable_upnp: true,
        utxoindex: true,
        override_params_file: Some(override_params_path.to_string_lossy().to_string()),
        ..Default::default()
    };
    let candidate = Args {
        unified_simnet_candidate: true,
        candidate_developer_address: Some(developer.to_string()),
        candidate_community_address: Some(community.to_string()),
        ..plain.clone()
    };
    let total_fd_limit = 10;

    let mut syncer = Daemon::new_random_with_args(Args { archival: true, ..candidate.clone() }, total_fd_limit);
    let syncer_rpc = syncer.start().await;
    // Mine at the 100 ms target rate: with PoW skipped, mining much faster than the target drives
    // the difficulty of these small-window test params past the work bound within ~800 blocks.
    let mut pace = tokio::time::interval(Duration::from_millis(100));
    for n in 0..1_540 {
        pace.tick().await;
        let template = tokio::time::timeout(Duration::from_secs(30), syncer_rpc.get_block_template(miner.clone(), vec![]))
            .await
            .unwrap_or_else(|_| panic!("block {n}: template timed out"))
            .unwrap_or_else(|err| panic!("block {n}: template: {err}"));
        let report = tokio::time::timeout(Duration::from_secs(30), syncer_rpc.submit_block(template.block, false))
            .await
            .unwrap_or_else(|_| panic!("block {n}: submit timed out"))
            .unwrap_or_else(|err| panic!("block {n}: submit: {err}"));
        assert!(report.report.is_success(), "block {n}: {report:?}");
    }

    let sink = syncer_rpc.get_block_dag_info().await.unwrap().sink;
    let sink_blue_score = syncer_rpc.get_block(sink, false).await.unwrap().header.blue_score;
    assert!(sink_blue_score > 1_510, "mined past the Bootstrap: blue score {sink_blue_score}");
    let settled = sink_blue_score - 1;
    let expected = cumulative_kazmi(settled);
    let supply = syncer_rpc.get_coin_supply().await.unwrap().circulating_sompi;
    assert_eq!(supply, expected, "issuance equals the 29B schedule prefix through unit {settled}");
    let developer_paid = syncer_rpc.get_balance_by_address(developer.clone()).await.unwrap();
    let community_paid = syncer_rpc.get_balance_by_address(community.clone()).await.unwrap();
    let miner_paid = syncer_rpc.get_balance_by_address(miner.clone()).await.unwrap();
    assert_eq!(miner_paid + developer_paid + community_paid, expected);
    assert_eq!(community_paid, 0, "no KRN can qualify, so Standard Mode never starts and the KCF receives nothing");
    assert!(developer_paid.abs_diff(expected / 10) <= settled, "development share is 10 %: {developer_paid} of {expected}");

    // A fresh candidate node imports the pruning point with its issuance state and agrees.
    let mut receiver = Daemon::new_random_with_args(candidate.clone(), total_fd_limit);
    let receiver_rpc = receiver.start().await;
    receiver_rpc.add_peer(format!("127.0.0.1:{}", syncer.p2p_port).try_into().unwrap(), true).await.unwrap();
    let check = receiver_rpc.clone();
    wait_for(
        200,
        300,
        move || {
            let client = check.clone();
            Box::pin(async move { client.get_block_dag_info().await.unwrap().sink == sink })
        },
        "candidate receiver did not sync",
    )
    .await;
    assert_ne!(receiver_rpc.get_block_dag_info().await.unwrap().pruning_point_hash, SIMNET_GENESIS.hash);
    assert_eq!(receiver_rpc.get_coin_supply().await.unwrap().circulating_sompi, expected);

    // A plain Simnet node follows different reward rules and does not take the candidate chain.
    let target_daa = syncer_rpc.get_server_info().await.unwrap().virtual_daa_score;
    let mut outsider = Daemon::new_random_with_args(plain.clone(), total_fd_limit);
    let outsider_rpc = outsider.start().await;
    outsider_rpc.add_peer(format!("127.0.0.1:{}", syncer.p2p_port).try_into().unwrap(), false).await.unwrap();
    tokio::time::sleep(Duration::from_secs(10)).await;
    assert!(
        outsider_rpc.get_server_info().await.unwrap().virtual_daa_score < target_daa,
        "a plain Simnet node must not accept the candidate chain"
    );

    for rpc in [&syncer_rpc, &receiver_rpc, &outsider_rpc] {
        rpc.disconnect().await.unwrap();
    }
    syncer.shutdown();
    receiver.shutdown();
    outsider.shutdown();
}
