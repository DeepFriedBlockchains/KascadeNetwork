#![cfg(target_os = "linux")]

use kaspa_addresses::{Address, Version};
use kaspa_consensus_core::{
    config::{genesis::SIMNET_GENESIS, params::BlockrateParams},
    header::Header,
    network::NetworkType,
};
use kaspa_grpc_client::GrpcClient;
use kaspa_hashes::Hash;
use kaspa_pow::State;
use kaspa_rpc_core::{
    GetBlockDagInfoResponse, RpcPeerAddress, SubmitBlockRejectReason, SubmitBlockReport, api::rpc::RpcApi,
    notify::mode::NotificationMode,
};
use std::{
    fs::File,
    os::unix::process::ExitStatusExt,
    path::Path,
    process::{Child, Command, ExitStatus},
    sync::Arc,
    time::Duration,
};
use tokio::{
    io::copy_bidirectional,
    net::{TcpListener, TcpStream},
    task::JoinSet,
    time::{Instant, sleep, sleep_until, timeout},
};

#[derive(Clone, Copy, Default)]
struct NodeOptions<'a> {
    params: Option<&'a Path>,
    upstream_port: Option<u16>,
    manual_peer: bool,
}

struct Node(Child);

impl Node {
    fn start(
        binary: &Path,
        data_root: &Path,
        logs: &Path,
        index: u16,
        label: &str,
        test_mining: bool,
        options: NodeOptions<'_>,
    ) -> Self {
        let name = ["a", "b", "c"][usize::from(index - 1)];
        let base_port = 19_000 + index * 100;
        let mut command = Command::new(binary);
        command
            .arg("--simnet")
            .arg(format!("--appdir={}", data_root.join(format!("phase6-node-{name}")).display()))
            .arg(format!("--listen=127.0.0.1:{}", base_port + 11))
            .arg(format!("--rpclisten=127.0.0.1:{}", base_port + 10))
            .args(["--nodnsseed", "--disable-upnp"]);
        if index == 1 || options.manual_peer {
            command.arg("--outpeers=0");
        } else {
            command.arg(format!("--connect=127.0.0.1:{}", options.upstream_port.unwrap_or(19111)));
        }
        if options.manual_peer {
            command.arg("--unsaferpc");
        }
        if test_mining {
            command.arg("--enable-unsynced-mining");
        }

        if let Some(params) = options.params {
            command.arg(format!("--override-params-file={}", params.display()));
            command.args(["--perf-metrics", "--perf-metrics-interval-sec=1"]);
        }
        let log = File::create(logs.join(format!("{label}.log"))).unwrap();
        command.stdout(log.try_clone().unwrap()).stderr(log);
        eprintln!("starting {label}: {command:?}");
        Self(command.spawn().unwrap())
    }

    async fn stop(&mut self) {
        let pid = self.0.id().to_string();
        assert!(Command::new("kill").args(["-INT", &pid]).status().unwrap().success());
        let status = self.wait_for_exit().await;
        assert!(status.success(), "kaspad exited with {status}");
    }

    async fn kill_unclean(&mut self) {
        self.0.kill().expect("could not send SIGKILL to the relay");
        let status = self.wait_for_exit().await;
        assert_eq!(status.signal(), Some(9), "relay did not exit through SIGKILL: {status}");
    }

    async fn wait_for_exit(&mut self) -> ExitStatus {
        timeout(Duration::from_secs(30), async {
            loop {
                if let Some(status) = self.0.try_wait().unwrap() {
                    return status;
                }
                sleep(Duration::from_millis(100)).await;
            }
        })
        .await
        .expect("kaspad did not exit after termination")
    }
}

impl Drop for Node {
    fn drop(&mut self) {
        if self.0.try_wait().ok().flatten().is_none() {
            let _ = self.0.kill();
            let _ = self.0.wait();
        }
    }
}

async fn connect(rpc_port: u16) -> GrpcClient {
    timeout(Duration::from_secs(60), async {
        loop {
            if let Ok(client) = GrpcClient::connect_with_args(
                NotificationMode::Direct,
                format!("grpc://127.0.0.1:{rpc_port}"),
                None,
                false,
                None,
                false,
                Some(500_000),
                Default::default(),
            )
            .await
            {
                return client;
            }
            sleep(Duration::from_millis(100)).await;
        }
    })
    .await
    .expect("loopback gRPC did not start")
}

async fn expect_peers(client: &GrpcClient, count: usize) {
    let mut last_count = None;
    timeout(Duration::from_secs(60), async {
        loop {
            let connected = client.get_connected_peer_info().await.unwrap().peer_info.len();
            if connected == count {
                return;
            }
            last_count = Some(connected);
            sleep(Duration::from_millis(100)).await;
        }
    })
    .await
    .unwrap_or_else(|_| panic!("loopback peer topology did not converge: expected {count}, last observed {last_count:?}"));
}

async fn expect_tip(client: &GrpcClient, tip: Hash) -> GetBlockDagInfoResponse {
    let mut last_seen = None;
    timeout(Duration::from_secs(60), async {
        loop {
            let info = client.get_block_dag_info().await.unwrap();
            if info.sink == tip {
                return info;
            }
            last_seen = Some((info.sink, info.block_count));
            sleep(Duration::from_millis(100)).await;
        }
    })
    .await
    .unwrap_or_else(|_| panic!("selected DAG tip did not converge: expected {tip}, last observed (tip, block count) {last_seen:?}"))
}

async fn submit_block(client: &GrpcClient) -> Hash {
    let address = Address::new(NetworkType::Simnet.into(), Version::PubKey, &[0; 32]);
    let block = client.get_block_template(address, vec![]).await.unwrap().block;
    let hash = Header::try_from(&block.header).unwrap().hash;
    let response = client.submit_block(block, false).await.unwrap();
    assert!(response.report.is_success(), "Simnet block rejected: {}", response.reject_detail);
    hash
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "requires a built kaspad binary and isolated Linux runner"]
async fn phase6_loopback_cli_runbook() {
    let binary = std::env::var_os("KASCADE_CLI_KASPAD").unwrap();
    let binary = Path::new(&binary);
    let log_dir = std::env::var_os("KASCADE_CLI_LOGS").unwrap();
    let log_dir = Path::new(&log_dir);
    let data = tempfile::tempdir().unwrap();

    let mut a = Node::start(binary, data.path(), log_dir, 1, "a-start", false, NodeOptions::default());
    let a_rpc = connect(19110).await;
    let mut b = Node::start(binary, data.path(), log_dir, 2, "b-start", false, NodeOptions::default());
    let b_rpc = connect(19210).await;
    let mut c = Node::start(binary, data.path(), log_dir, 3, "c-start", false, NodeOptions::default());
    let c_rpc = connect(19310).await;

    expect_peers(&a_rpc, 2).await;
    for client in [&a_rpc, &b_rpc, &c_rpc] {
        assert_eq!(client.get_current_network().await.unwrap(), NetworkType::Simnet);
        let dag = expect_tip(client, SIMNET_GENESIS.hash).await;
        assert_eq!(dag.pruning_point_hash, SIMNET_GENESIS.hash);
    }
    eprintln!("documented startup commands selected matching Simnet genesis and formed a two-follower topology");

    a_rpc.disconnect().await.unwrap();
    a.stop().await;
    let mut a = Node::start(binary, data.path(), log_dir, 1, "a-test-mining", true, NodeOptions::default());
    let a_rpc = connect(19110).await;
    expect_peers(&a_rpc, 2).await;
    let first = submit_block(&a_rpc).await;
    let before = expect_tip(&c_rpc, first).await;
    expect_tip(&b_rpc, first).await;
    c_rpc.disconnect().await.unwrap();
    c.stop().await;
    expect_peers(&a_rpc, 1).await;

    let second = submit_block(&a_rpc).await;
    assert_ne!(first, second);
    expect_tip(&b_rpc, second).await;
    let mut c = Node::start(binary, data.path(), log_dir, 3, "c-reopen", false, NodeOptions::default());
    let c_rpc = connect(19310).await;
    expect_peers(&a_rpc, 2).await;
    let recovered = expect_tip(&c_rpc, second).await;
    let authority = expect_tip(&a_rpc, second).await;
    assert!(recovered.block_count > before.block_count);
    assert_eq!(recovered.pruning_point_hash, authority.pruning_point_hash);
    assert_eq!(recovered.virtual_daa_score, authority.virtual_daa_score);
    eprintln!("reopened follower caught up to tip {second} and matched the authority's pruning point and virtual DAA");

    for client in [&a_rpc, &b_rpc, &c_rpc] {
        client.disconnect().await.unwrap();
    }
    c.stop().await;
    b.stop().await;
    a.stop().await;
    eprintln!("all three daemon processes exited successfully after SIGINT");
}

async fn record_node_metrics(client: &GrpcClient, node: &str, stage: &str) {
    let report = timeout(Duration::from_secs(10), async {
        loop {
            let report = client.get_metrics(true, true, true, false, true, false).await.unwrap();
            if report.process_metrics.as_ref().expect("node must return requested process metrics").resident_set_size > 0 {
                return report;
            }
            sleep(Duration::from_millis(100)).await;
        }
    })
    .await
    .unwrap_or_else(|_| panic!("node {node} did not publish a process sample at {stage}"));
    let process = report.process_metrics.expect("node must return requested process metrics");
    let bandwidth = report.bandwidth_metrics.expect("node must return requested bandwidth metrics");
    let storage = report.storage_metrics.expect("node must return requested storage metrics");
    let row = serde_json::json!({
        "node": node,
        "stage": stage,
        "server_time": report.server_time,
        "cpu_usage": process.cpu_usage,
        "rss_bytes": process.resident_set_size,
        "disk_io_read_bytes": process.disk_io_read_bytes,
        "disk_io_write_bytes": process.disk_io_write_bytes,
        "storage_size_bytes": storage.storage_size_bytes,
        "p2p_bytes_sent": bandwidth.p2p_bytes_tx,
        "p2p_bytes_received": bandwidth.p2p_bytes_rx,
    });
    eprintln!("phase6_node_metrics,{row}");
}

async fn submit_real_pow_block(client: &GrpcClient, prove_pow_enabled: bool) -> Hash {
    let address = Address::new(NetworkType::Simnet.into(), Version::PubKey, &[0; 32]);
    let mut block = client.get_block_template(address, vec![]).await.unwrap().block;
    let candidate = Header::try_from(&block.header).unwrap();
    let state = State::new(&candidate);
    let native_limit = 16_384;
    assert!(candidate.aux_pow.is_none());

    if prove_pow_enabled {
        let mut invalid = block.clone();
        invalid.header.nonce = (0..native_limit).find(|nonce| !state.check_pow(*nonce).0).expect("need an above-target nonce");
        let rejected = client.submit_block(invalid, false).await.unwrap();
        assert!(matches!(rejected.report, SubmitBlockReport::Reject(SubmitBlockRejectReason::BlockInvalid)));
    }

    block.header.nonce = (0..native_limit).find(|nonce| state.check_pow(*nonce).0).expect("need an easy valid nonce");
    let hash = Header::try_from(&block.header).unwrap().hash;
    let duplicate = prove_pow_enabled.then(|| block.clone());
    let accepted = client.submit_block(block, false).await.unwrap();
    assert!(accepted.report.is_success(), "real Simnet proof rejected: {}", accepted.reject_detail);
    if let Some(duplicate) = duplicate {
        let before = expect_tip(client, hash).await;
        let replay = client.submit_block(duplicate, false).await.unwrap();
        let after = expect_tip(client, hash).await;
        assert_eq!(after.block_count, before.block_count);
        assert_eq!(after.virtual_daa_score, before.virtual_daa_score);
        assert_eq!(after.pruning_point_hash, before.pruning_point_hash);
        eprintln!("duplicate native-PoW submission left DAG state unchanged: {:?}", replay.report);
    }
    hash
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "requires a built kaspad binary and isolated Linux runner"]
async fn phase6_loopback_cli_real_pow_recovery() {
    let binary = std::env::var_os("KASCADE_CLI_KASPAD").unwrap();
    let binary = Path::new(&binary);
    let log_dir = std::env::var_os("KASCADE_CLI_LOGS").unwrap();
    let log_dir = Path::new(&log_dir);
    let data = tempfile::tempdir().unwrap();
    let params_file = log_dir.join("native-pow-params.json");
    std::fs::write(&params_file, r#"{"skip_proof_of_work":false,"shielded_coinbase":false}"#).unwrap();
    let options = NodeOptions { params: Some(params_file.as_path()), ..Default::default() };

    let mut a = Node::start(binary, data.path(), log_dir, 1, "a-real-pow", true, options);
    let a_rpc = connect(19110).await;
    let mut b = Node::start(binary, data.path(), log_dir, 2, "b-real-pow", false, options);
    let b_rpc = connect(19210).await;
    let mut c = Node::start(binary, data.path(), log_dir, 3, "c-real-pow", false, options);
    let c_rpc = connect(19310).await;
    expect_peers(&a_rpc, 2).await;

    let genesis = expect_tip(&a_rpc, SIMNET_GENESIS.hash).await;
    for client in [&a_rpc, &b_rpc, &c_rpc] {
        assert_eq!(client.get_current_network().await.unwrap(), NetworkType::Simnet);
        let dag = expect_tip(client, SIMNET_GENESIS.hash).await;
        assert_eq!(dag.block_count, genesis.block_count);
        assert_eq!(dag.pruning_point_hash, SIMNET_GENESIS.hash);
        assert_eq!(dag.virtual_daa_score, genesis.virtual_daa_score);
    }

    for (name, client) in [("a", &a_rpc), ("b", &b_rpc), ("c", &c_rpc)] {
        record_node_metrics(client, name, "genesis").await;
    }

    let mut tip = SIMNET_GENESIS.hash;
    for i in 0..6 {
        let next = submit_real_pow_block(&a_rpc, i == 0).await;
        assert_ne!(next, tip);
        tip = next;
        for client in [&a_rpc, &b_rpc, &c_rpc] {
            expect_tip(client, tip).await;
        }
    }

    let before = expect_tip(&c_rpc, tip).await;
    record_node_metrics(&c_rpc, "c", "before_stop").await;
    c_rpc.disconnect().await.unwrap();
    c.stop().await;
    let offline_started = std::time::Instant::now();
    expect_peers(&a_rpc, 1).await;
    for _ in 0..6 {
        let next = submit_real_pow_block(&a_rpc, false).await;
        assert_ne!(next, tip);
        tip = next;
        for client in [&a_rpc, &b_rpc] {
            expect_tip(client, tip).await;
        }
    }

    let offline_ms = offline_started.elapsed().as_millis();
    let reopen_started = std::time::Instant::now();
    let mut c = Node::start(binary, data.path(), log_dir, 3, "c-real-pow-reopen", false, options);
    let c_rpc = connect(19310).await;
    let rpc_ready_ms = reopen_started.elapsed().as_millis();
    expect_peers(&a_rpc, 2).await;
    let recovered = expect_tip(&c_rpc, tip).await;
    let converged_ms = reopen_started.elapsed().as_millis();
    let authority = expect_tip(&a_rpc, tip).await;
    let peer = expect_tip(&b_rpc, tip).await;
    assert_eq!(before.block_count, genesis.block_count + 6);
    assert_eq!(authority.block_count, genesis.block_count + 12);
    assert_eq!(recovered.block_count, before.block_count + 6);
    for dag in [&peer, &recovered] {
        assert_eq!(dag.block_count, authority.block_count);
        assert_eq!(dag.pruning_point_hash, authority.pruning_point_hash);
        assert_eq!(dag.virtual_daa_score, authority.virtual_daa_score);
    }
    let recovery = serde_json::json!({
        "follower": "c",
        "accepted_blocks": authority.block_count - genesis.block_count,
        "missed_blocks": recovered.block_count - before.block_count,
        "final_block_count": authority.block_count,
        "final_pruning_point": authority.pruning_point_hash.to_string(),
        "final_virtual_daa_score": authority.virtual_daa_score,
        "offline_ms": offline_ms,
        "reopen_to_rpc_ready_ms": rpc_ready_ms,
        "reopen_to_tip_convergence_ms": converged_ms,
        "final_tip": tip.to_string(),
    });
    eprintln!("phase6_recovery,{recovery}");

    for (name, client) in [("a", &a_rpc), ("b", &b_rpc), ("c", &c_rpc)] {
        record_node_metrics(client, name, "converged").await;
        client.disconnect().await.unwrap();
    }
    c.stop().await;
    b.stop().await;
    a.stop().await;
}

const SUSTAINED_DEFAULT_CONNECTED_BLOCKS: u32 = 61;
const SUSTAINED_RESOURCE_SAMPLE_BLOCKS: u32 = 100;
const SUSTAINED_OFFLINE_BLOCKS: u32 = 10;
const SUSTAINED_REJOINED_BLOCKS: u32 = 5;

#[derive(Clone, Copy)]
enum NativePace {
    OneSecond,
    FiveBps,
}

impl NativePace {
    fn from_env() -> Self {
        match std::env::var("KASCADE_CLI_NATIVE_PACE") {
            Ok(value) if value == "one-second" => Self::OneSecond,
            Ok(value) if value == "five-bps" => Self::FiveBps,
            Err(std::env::VarError::NotPresent) => Self::OneSecond,
            invalid => panic!("unsupported KASCADE_CLI_NATIVE_PACE: {invalid:?}"),
        }
    }

    fn interval(self) -> Duration {
        match self {
            Self::OneSecond => Duration::from_secs(1),
            Self::FiveBps => Duration::from_millis(BlockrateParams::new::<5>().target_time_per_block),
        }
    }
}

fn sustained_connected_blocks(pace: NativePace) -> u32 {
    let max_blocks = match pace {
        NativePace::OneSecond => 1_000,
        NativePace::FiveBps => 10_000,
    };
    match std::env::var("KASCADE_CLI_CONNECTED_BLOCKS") {
        Ok(value) => {
            let blocks = value.parse::<u32>().expect("connected block count must be an integer");
            assert!(
                (2..=max_blocks).contains(&blocks),
                "connected block count must be between 2 and {max_blocks} for the selected pace"
            );
            blocks
        }
        Err(std::env::VarError::NotPresent) => SUSTAINED_DEFAULT_CONNECTED_BLOCKS,
        Err(error) => panic!("invalid KASCADE_CLI_CONNECTED_BLOCKS: {error}"),
    }
}

fn logical_data_size(path: &Path) -> std::io::Result<u64> {
    let mut bytes = 0;
    for entry in std::fs::read_dir(path)? {
        let entry = entry?;
        let kind = entry.file_type()?;
        let entry_bytes = if kind.is_dir() {
            logical_data_size(&entry.path())
        } else if kind.is_file() {
            entry.metadata().map(|metadata| metadata.len())
        } else {
            continue;
        };
        match entry_bytes {
            Ok(size) => bytes += size,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => return Err(error),
        }
    }
    Ok(bytes)
}

fn measure_node_data(root: &Path) -> std::collections::BTreeMap<&'static str, u64> {
    ["a", "b", "c"]
        .into_iter()
        .map(|node| {
            let path = root.join(format!("phase6-node-{node}"));
            let size = logical_data_size(&path).unwrap_or_else(|error| panic!("cannot sample node {node} data size: {error}"));
            (node, size)
        })
        .collect()
}

async fn mine_paced_native_blocks(
    leader: &GrpcClient,
    followers: &[&GrpcClient],
    phase: &str,
    count: u32,
    mut tip: Hash,
    pace: NativePace,
) -> (Vec<Hash>, Duration, Duration) {
    let mut accepted_blocks = Vec::with_capacity(count as usize);
    let mut next_start = Instant::now();
    let mut accepted = next_start;
    let mut first_accepted = accepted;
    let mut first_mining_start = accepted;
    let mut max_tip_wait = Duration::ZERO;
    for sequence in 1..=count {
        let scheduled_start = next_start;
        let ready_to_sleep = Instant::now();
        sleep_until(next_start).await;
        let mine_started = Instant::now();
        let verify_pow_gate = matches!(pace, NativePace::FiveBps) && phase == "connected" && sequence == 1;
        let block = timeout(Duration::from_secs(15), submit_real_pow_block(leader, verify_pow_gate))
            .await
            .unwrap_or_else(|_| panic!("{phase} block {sequence} could not be mined and submitted within 15 seconds"));
        assert_ne!(tip, block);
        tip = block;
        accepted_blocks.push(block);
        accepted = Instant::now();
        // Anchor the next deadline to this actual attempt. A slow iteration cannot queue a burst.
        next_start = match pace {
            NativePace::OneSecond => accepted,
            NativePace::FiveBps => mine_started,
        } + pace.interval();
        if sequence == 1 {
            first_accepted = accepted;
            first_mining_start = mine_started;
        }
        let leader_dag = expect_tip(leader, tip).await;
        let leader_selection = accepted.elapsed().as_micros();
        let mut follower_selections = Vec::with_capacity(followers.len());
        for client in followers.iter().copied() {
            expect_tip(client, tip).await;
            follower_selections.push(accepted.elapsed().as_micros());
        }
        let tip_wait = accepted.elapsed();
        max_tip_wait = max_tip_wait.max(tip_wait);
        let observation = serde_json::json!({
            "phase": phase,
            "sequence": sequence,
            "tip": tip.to_string(),
            "accepted_since_phase_start_ms": accepted.duration_since(first_accepted).as_millis(),
            "mining_started_since_phase_start_ms": mine_started.duration_since(first_mining_start).as_millis(),
            "mine_and_submit_ms": accepted.duration_since(mine_started).as_millis(),
            "start_deadline_lateness_us": mine_started.saturating_duration_since(scheduled_start).as_micros(),
            "ready_before_deadline_us": scheduled_start.saturating_duration_since(ready_to_sleep).as_micros(),
            "ready_after_deadline_us": ready_to_sleep.saturating_duration_since(scheduled_start).as_micros(),
            "leader_rpc_selected_us": leader_selection,
            "follower_rpc_selected_in_poll_order_us": follower_selections,
            "all_expected_nodes_selected_ms": tip_wait.as_millis(),
            "leader_rpc_difficulty": leader_dag.difficulty,
            "virtual_daa_score": leader_dag.virtual_daa_score,
        });
        eprintln!("phase6_native_paced_block,{observation}");
        if phase == "connected" && sequence.is_multiple_of(SUSTAINED_RESOURCE_SAMPLE_BLOCKS) {
            let stage = format!("connected-{sequence}");
            for (name, client) in ["a", "b", "c"].into_iter().zip(std::iter::once(leader).chain(followers.iter().copied())) {
                record_node_metrics(client, name, &stage).await;
            }
        }
    }
    (accepted_blocks, accepted.duration_since(first_accepted), max_tip_wait)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "requires a built kaspad binary and isolated Linux runner"]
async fn phase6_loopback_cli_sustained_native_pow() {
    let pace = NativePace::from_env();
    let connected_blocks = sustained_connected_blocks(pace);
    let binary = std::env::var_os("KASCADE_CLI_KASPAD").unwrap();
    let binary = Path::new(&binary);
    let logs = std::env::var_os("KASCADE_CLI_LOGS").unwrap();
    let logs = Path::new(&logs);
    let data = tempfile::tempdir().unwrap();
    let params = logs.join("native-pow-params.json");
    let mut overrides = serde_json::json!({"skip_proof_of_work": false, "shielded_coinbase": false});
    if matches!(pace, NativePace::FiveBps) {
        overrides["blockrate"] = serde_json::to_value(BlockrateParams::new::<5>()).unwrap();
    }
    std::fs::write(&params, serde_json::to_vec(&overrides).unwrap()).unwrap();
    let options = NodeOptions { params: Some(&params), ..Default::default() };

    let mut a = Node::start(binary, data.path(), logs, 1, "a-sustained", true, options);
    let a_rpc = connect(19110).await;
    let mut b = Node::start(binary, data.path(), logs, 2, "b-sustained", false, options);
    let b_rpc = connect(19210).await;
    let mut c = Node::start(binary, data.path(), logs, 3, "c-sustained", false, options);
    let c_rpc = connect(19310).await;
    expect_peers(&a_rpc, 2).await;
    let genesis = expect_tip(&a_rpc, SIMNET_GENESIS.hash).await;
    for (name, client) in [("a", &a_rpc), ("b", &b_rpc), ("c", &c_rpc)] {
        assert_eq!(client.get_current_network().await.unwrap(), NetworkType::Simnet);
        let dag = expect_tip(client, SIMNET_GENESIS.hash).await;
        assert_eq!(dag.block_count, genesis.block_count);
        assert_eq!(dag.pruning_point_hash, SIMNET_GENESIS.hash);
        assert_eq!(dag.virtual_daa_score, genesis.virtual_daa_score);
        record_node_metrics(client, name, "genesis").await;
    }
    let genesis_data_bytes = measure_node_data(data.path());

    let (connected_hashes, connected_span, connected_max_wait) =
        mine_paced_native_blocks(&a_rpc, &[&b_rpc, &c_rpc], "connected", connected_blocks, SIMNET_GENESIS.hash, pace).await;
    let connected_tip = *connected_hashes.last().unwrap();
    let before = expect_tip(&c_rpc, connected_tip).await;
    assert_eq!(before.virtual_daa_score - genesis.virtual_daa_score, u64::from(connected_blocks));
    record_node_metrics(&c_rpc, "c", "before_stop").await;
    c_rpc.disconnect().await.unwrap();
    c.stop().await;
    expect_peers(&a_rpc, 1).await;

    let offline_started = Instant::now();
    let (offline_hashes, offline_span, _) =
        mine_paced_native_blocks(&a_rpc, &[&b_rpc], "offline", SUSTAINED_OFFLINE_BLOCKS, connected_tip, pace).await;
    let offline_tip = *offline_hashes.last().unwrap();
    let offline_duration = offline_started.elapsed();
    let reopen_started = Instant::now();
    let mut c = Node::start(binary, data.path(), logs, 3, "c-sustained-reopen", false, options);
    let c_rpc = connect(19310).await;
    let reopen_rpc_ready = reopen_started.elapsed();
    expect_peers(&a_rpc, 2).await;
    expect_peers(&c_rpc, 1).await;
    let recovered = expect_tip(&c_rpc, offline_tip).await;
    let reopen_converged = reopen_started.elapsed();
    // The RPC block-count estimate is relative to the retention root, which
    // can advance during catch-up. Verify the exact selected suffix instead.
    let recovered_chain = c_rpc.get_virtual_chain_from_block(connected_tip, false, None).await.unwrap();
    assert!(recovered_chain.removed_chain_block_hashes.is_empty());
    assert_eq!(recovered_chain.added_chain_block_hashes, offline_hashes);
    assert_eq!(recovered.virtual_daa_score - before.virtual_daa_score, u64::from(SUSTAINED_OFFLINE_BLOCKS));

    let (rejoined_hashes, rejoined_span, _) =
        mine_paced_native_blocks(&a_rpc, &[&b_rpc, &c_rpc], "rejoined", SUSTAINED_REJOINED_BLOCKS, offline_tip, pace).await;
    let tip = *rejoined_hashes.last().unwrap();
    let authority = expect_tip(&a_rpc, tip).await;
    let accepted_total = u64::from(connected_blocks + SUSTAINED_OFFLINE_BLOCKS + SUSTAINED_REJOINED_BLOCKS);
    assert_eq!(authority.virtual_daa_score - genesis.virtual_daa_score, accepted_total);
    for (name, client) in [("a", &a_rpc), ("b", &b_rpc), ("c", &c_rpc)] {
        let dag = expect_tip(client, tip).await;
        assert_eq!(dag.pruning_point_hash, authority.pruning_point_hash);
        assert_eq!(dag.virtual_daa_score, authority.virtual_daa_score);
        let chain = client.get_virtual_chain_from_block(offline_tip, false, None).await.unwrap();
        assert!(chain.removed_chain_block_hashes.is_empty(), "node {name} replaced the recovered tip");
        assert_eq!(chain.added_chain_block_hashes, rejoined_hashes, "node {name} selected a different suffix after rejoin");
        record_node_metrics(client, name, "converged").await;
        client.disconnect().await.unwrap();
    }
    let final_running_data_bytes = measure_node_data(data.path());
    c.stop().await;
    b.stop().await;
    a.stop().await;
    let final_stopped_data_bytes = measure_node_data(data.path());

    let result = serde_json::json!({
        "target_submission_interval_ms": pace.interval().as_millis(),
        "accepted_blocks": accepted_total,
        "connected_blocks": connected_blocks,
        "connected_first_to_last_accept_ms": connected_span.as_millis(),
        "connected_observed_bps": f64::from(connected_blocks - 1) / connected_span.as_secs_f64(),
        "connected_max_all_expected_nodes_selected_ms": connected_max_wait.as_millis(),
        "missed_blocks": recovered_chain.added_chain_block_hashes.len(),
        "recovered_offline_hashes": recovered_chain.added_chain_block_hashes.iter().map(ToString::to_string).collect::<Vec<_>>(),
        "follower_retained_block_estimate": {"before_stop": before.block_count, "after_recovery": recovered.block_count},
        "offline_first_to_last_accept_ms": offline_span.as_millis(),
        "offline_workload_ms": offline_duration.as_millis(),
        "reopen_to_rpc_ready_ms": reopen_rpc_ready.as_millis(),
        "reopen_to_tip_convergence_ms": reopen_converged.as_millis(),
        "rejoined_blocks": SUSTAINED_REJOINED_BLOCKS,
        "rejoined_first_to_last_accept_ms": rejoined_span.as_millis(),
        "final_tip": tip.to_string(),
        "final_retained_block_estimate": authority.block_count,
        "final_pruning_point": authority.pruning_point_hash.to_string(),
        "final_virtual_daa_score": authority.virtual_daa_score,
        "node_data_logical_bytes": {
            "genesis_running": genesis_data_bytes,
            "final_running": final_running_data_bytes,
            "final_stopped": final_stopped_data_bytes,
        },
    });
    std::fs::write(logs.join("sustained.json"), serde_json::to_string_pretty(&result).unwrap()).unwrap();
    eprintln!("phase6_native_sustained,{result}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "requires a built kaspad binary and isolated Linux runner"]
async fn phase6_loopback_cli_repeated_native_follower_restarts() {
    const OFFLINE_BLOCKS: u32 = 75;
    let binary = std::env::var_os("KASCADE_CLI_KASPAD").unwrap();
    let binary = Path::new(&binary);
    let logs = std::env::var_os("KASCADE_CLI_LOGS").unwrap();
    let logs = Path::new(&logs);
    let data = tempfile::tempdir().unwrap();
    let params = logs.join("native-pow-params.json");
    let profile = serde_json::json!({
        "skip_proof_of_work": false,
        "shielded_coinbase": false,
        "blockrate": BlockrateParams::new::<5>(),
    });
    std::fs::write(&params, serde_json::to_vec(&profile).unwrap()).unwrap();
    let options = NodeOptions { params: Some(&params), ..Default::default() };

    let mut a = Node::start(binary, data.path(), logs, 1, "a-restart", true, options);
    let a_rpc = connect(19110).await;
    let b = Node::start(binary, data.path(), logs, 2, "b-restart", false, options);
    let c = Node::start(binary, data.path(), logs, 3, "c-restart", false, options);
    let mut followers = [(b, connect(19210).await), (c, connect(19310).await)];
    expect_peers(&a_rpc, 2).await;
    for rpc in [&a_rpc, &followers[0].1, &followers[1].1] {
        assert_eq!(rpc.get_current_network().await.unwrap(), NetworkType::Simnet);
        expect_tip(rpc, SIMNET_GENESIS.hash).await;
    }
    let mut tip = submit_real_pow_block(&a_rpc, true).await;
    let mut cycles = Vec::new();

    for (cycle, index) in [1usize, 0, 1].into_iter().enumerate() {
        let follower = ["b", "c"][index];
        let rpc_port = [19210, 19310][index];
        let survivor = 1 - index;
        let before = expect_tip(&a_rpc, tip).await;
        for (_, rpc) in &followers {
            let info = expect_tip(rpc, tip).await;
            assert_eq!(info.virtual_daa_score, before.virtual_daa_score);
            assert_eq!(info.pruning_point_hash, before.pruning_point_hash);
        }
        let (node, rpc) = &mut followers[index];
        rpc.disconnect().await.unwrap();
        node.stop().await;
        expect_peers(&a_rpc, 1).await;

        let phase = format!("offline-{}", cycle + 1);
        let offline_started = Instant::now();
        let (missed, accepted_span, _) =
            mine_paced_native_blocks(&a_rpc, &[&followers[survivor].1], &phase, OFFLINE_BLOCKS, tip, NativePace::FiveBps).await;
        let offline_duration = offline_started.elapsed();
        let last = *missed.last().unwrap();

        // Enable the peer manually after checking persisted state. The RPC
        // listener in this isolated fixture remains on loopback.
        let label = format!("{follower}-reopen-{}", cycle + 1);
        let reopen_started = Instant::now();
        let reopened =
            Node::start(binary, data.path(), logs, index as u16 + 2, &label, false, NodeOptions { manual_peer: true, ..options });
        let reopened_rpc = connect(rpc_port).await;
        let rpc_ready = reopen_started.elapsed();
        let persisted = reopened_rpc.get_block_dag_info().await.unwrap();
        assert_eq!(persisted.sink, tip);
        assert_eq!(persisted.virtual_daa_score, before.virtual_daa_score);
        assert_eq!(persisted.pruning_point_hash, before.pruning_point_hash);
        assert!(reopened_rpc.get_connected_peer_info().await.unwrap().peer_info.is_empty());

        let catchup_started = Instant::now();
        reopened_rpc.add_peer("127.0.0.1:19111".try_into().unwrap(), true).await.unwrap();
        expect_peers(&reopened_rpc, 1).await;
        let recovered = expect_tip(&reopened_rpc, last).await;
        let catchup = catchup_started.elapsed();
        let authority = expect_tip(&a_rpc, last).await;
        assert_eq!(recovered.pruning_point_hash, authority.pruning_point_hash);
        assert_eq!(recovered.virtual_daa_score, before.virtual_daa_score + u64::from(OFFLINE_BLOCKS));
        let chain = reopened_rpc.get_virtual_chain_from_block(tip, false, None).await.unwrap();
        assert!(chain.removed_chain_block_hashes.is_empty());
        assert_eq!(chain.added_chain_block_hashes, missed);
        expect_peers(&a_rpc, 2).await;

        followers[index] = (reopened, reopened_rpc);
        let resumed = submit_real_pow_block(&a_rpc, false).await;
        let authority = expect_tip(&a_rpc, resumed).await;
        for (name, (_, rpc)) in ["b", "c"].into_iter().zip(&followers) {
            let info = expect_tip(rpc, resumed).await;
            assert_eq!(info.virtual_daa_score, authority.virtual_daa_score);
            assert_eq!(info.pruning_point_hash, authority.pruning_point_hash);
            record_node_metrics(rpc, name, &label).await;
        }
        record_node_metrics(&a_rpc, "a", &label).await;
        cycles.push(serde_json::json!({
            "cycle": cycle + 1,
            "follower": follower,
            "persisted_tip_before_peering": tip.to_string(),
            "offline_tip": last.to_string(),
            "recovered_hashes": chain.added_chain_block_hashes.iter().map(ToString::to_string).collect::<Vec<_>>(),
            "offline_workload_ms": offline_duration.as_millis(),
            "offline_first_to_last_accept_ms": accepted_span.as_millis(),
            "reopen_to_rpc_ms": rpc_ready.as_millis(),
            "peer_request_to_convergence_ms": catchup.as_millis(),
            "resumed_tip": resumed.to_string(),
            "resumed_virtual_daa_score": authority.virtual_daa_score,
        }));
        tip = resumed;
    }
    let final_dag = expect_tip(&a_rpc, tip).await;
    assert_eq!(final_dag.virtual_daa_score, 1 + 3 * (u64::from(OFFLINE_BLOCKS) + 1));
    for (node, rpc) in &mut followers {
        rpc.disconnect().await.unwrap();
        node.stop().await;
    }
    a_rpc.disconnect().await.unwrap();
    a.stop().await;
    let result = serde_json::json!({
        "cycles": cycles,
        "offline_blocks_per_cycle": OFFLINE_BLOCKS,
        "final_tip": tip.to_string(),
        "final_virtual_daa_score": final_dag.virtual_daa_score,
    });
    std::fs::write(logs.join("repeated-restarts.json"), serde_json::to_string_pretty(&result).unwrap()).unwrap();
    eprintln!("phase6_native_repeated_restarts,{result}");
}

async fn expect_p2p_listener(port: u16) {
    timeout(Duration::from_secs(60), async {
        while TcpStream::connect(("127.0.0.1", port)).await.is_err() {
            sleep(Duration::from_millis(100)).await;
        }
    })
    .await
    .unwrap_or_else(|_| panic!("loopback P2P listener did not start on port {port}"));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "requires a built kaspad binary and isolated Linux runner"]
async fn phase6_loopback_cli_native_relay_recovers_after_sigkill() {
    const OFFLINE_BLOCKS: u32 = 40;
    let binary = std::env::var_os("KASCADE_CLI_KASPAD").unwrap();
    let binary = Path::new(&binary);
    let logs = std::env::var_os("KASCADE_CLI_LOGS").unwrap();
    let logs = Path::new(&logs);
    let data = tempfile::tempdir().unwrap();
    let params = logs.join("native-pow-params.json");
    let profile = serde_json::json!({
        "skip_proof_of_work": false,
        "shielded_coinbase": false,
        "blockrate": BlockrateParams::new::<5>(),
    });
    std::fs::write(&params, serde_json::to_vec(&profile).unwrap()).unwrap();
    let options = NodeOptions { params: Some(&params), ..Default::default() };
    let manual = NodeOptions { manual_peer: true, ..options };

    let mut a = Node::start(binary, data.path(), logs, 1, "a-crash", true, options);
    let a_rpc = connect(19110).await;
    expect_p2p_listener(19111).await;
    // The relay needs an inbound listener for C. The ordinary follower's
    // --connect flag disables inbound peers, even with --listen set.
    let mut b = Node::start(binary, data.path(), logs, 2, "b-crash", false, manual);
    let b_rpc = connect(19210).await;
    expect_p2p_listener(19211).await;
    b_rpc.add_peer("127.0.0.1:19111".parse().unwrap(), true).await.unwrap();
    // The initial C → B request is one-shot so C stays isolated after B is killed.
    let mut c = Node::start(binary, data.path(), logs, 3, "c-crash", false, manual);
    let c_rpc = connect(19310).await;
    c_rpc.add_peer("127.0.0.1:19211".parse().unwrap(), false).await.unwrap();
    for (rpc, peers) in [(&a_rpc, 1), (&b_rpc, 2), (&c_rpc, 1)] {
        assert_eq!(rpc.get_current_network().await.unwrap(), NetworkType::Simnet);
        expect_peers(rpc, peers).await;
        expect_tip(rpc, SIMNET_GENESIS.hash).await;
    }
    for (rpc, upstream) in [(&b_rpc, "127.0.0.1:19111"), (&c_rpc, "127.0.0.1:19211")] {
        let upstream: RpcPeerAddress = upstream.parse().unwrap();
        assert!(
            rpc.get_connected_peer_info().await.unwrap().peer_info.iter().any(|peer| peer.is_outbound && peer.address == upstream)
        );
    }
    let anchor = submit_real_pow_block(&a_rpc, true).await;
    let before = expect_tip(&a_rpc, anchor).await;
    for peer in [&b_rpc, &c_rpc] {
        let info = expect_tip(peer, anchor).await;
        assert_eq!(info.virtual_daa_score, before.virtual_daa_score);
        assert_eq!(info.pruning_point_hash, before.pruning_point_hash);
    }
    // Kill the live relay without a graceful RPC or database shutdown.
    b.kill_unclean().await;
    drop(b_rpc);
    tokio::join!(expect_peers(&a_rpc, 0), expect_peers(&c_rpc, 0));
    let (missed, offline_span, _) =
        mine_paced_native_blocks(&a_rpc, &[], "crashed-relay", OFFLINE_BLOCKS, anchor, NativePace::FiveBps).await;
    let target = *missed.last().unwrap();
    let stale = c_rpc.get_block_dag_info().await.unwrap();
    assert_eq!(stale.sink, anchor);
    assert_eq!(stale.virtual_daa_score, before.virtual_daa_score);
    expect_peers(&c_rpc, 0).await;

    let reopening = Instant::now();
    let mut b = Node::start(binary, data.path(), logs, 2, "b-crash-reopen", false, manual);
    let b_rpc = connect(19210).await;
    let reopen_to_rpc = reopening.elapsed();
    let persisted = b_rpc.get_block_dag_info().await.unwrap();
    assert_eq!(persisted.sink, anchor);
    assert_eq!(persisted.virtual_daa_score, before.virtual_daa_score);
    assert_eq!(persisted.pruning_point_hash, before.pruning_point_hash);
    assert!(b_rpc.get_connected_peer_info().await.unwrap().peer_info.is_empty());

    let reconnecting = Instant::now();
    b_rpc.add_peer("127.0.0.1:19111".parse().unwrap(), true).await.unwrap();
    c_rpc.add_peer("127.0.0.1:19211".parse().unwrap(), true).await.unwrap();
    let (b_tip, c_tip) = tokio::join!(expect_tip(&b_rpc, target), expect_tip(&c_rpc, target));
    let reconnect_to_converged = reconnecting.elapsed();
    let mined = expect_tip(&a_rpc, target).await;
    assert_eq!(mined.virtual_daa_score, before.virtual_daa_score + u64::from(OFFLINE_BLOCKS));
    let mut recovered = [Vec::new(), Vec::new()];
    for ((rpc, info), hashes) in [(&b_rpc, b_tip), (&c_rpc, c_tip)].into_iter().zip(&mut recovered) {
        assert_eq!(info.virtual_daa_score, mined.virtual_daa_score);
        assert_eq!(info.pruning_point_hash, mined.pruning_point_hash);
        let chain = rpc.get_virtual_chain_from_block(anchor, false, None).await.unwrap();
        assert!(chain.removed_chain_block_hashes.is_empty());
        assert_eq!(chain.added_chain_block_hashes, missed);
        hashes.extend(chain.added_chain_block_hashes.iter().map(ToString::to_string));
    }
    let final_tip = submit_real_pow_block(&a_rpc, false).await;
    let final_dag = expect_tip(&a_rpc, final_tip).await;
    assert_eq!(final_dag.virtual_daa_score, mined.virtual_daa_score + 1);
    for (name, rpc, peers) in [("a", &a_rpc, 1), ("b", &b_rpc, 2), ("c", &c_rpc, 1)] {
        expect_peers(rpc, peers).await;
        let info = expect_tip(rpc, final_tip).await;
        assert_eq!(info.virtual_daa_score, final_dag.virtual_daa_score);
        assert_eq!(info.pruning_point_hash, final_dag.pruning_point_hash);
        record_node_metrics(rpc, name, "crash-recovered").await;
        rpc.disconnect().await.unwrap();
    }
    tokio::join!(a.stop(), b.stop(), c.stop());
    let result = serde_json::json!({
        "relay_exit_signal": 9,
        "anchor": anchor.to_string(),
        "offline_tip": target.to_string(),
        "b_recovered_hashes": recovered[0],
        "c_recovered_hashes": recovered[1],
        "offline_first_to_last_accept_ms": offline_span.as_millis(),
        "reopen_to_rpc_ms": reopen_to_rpc.as_millis(),
        "reconnect_to_both_converged_ms": reconnect_to_converged.as_millis(),
        "final_tip": final_tip.to_string(),
        "final_virtual_daa_score": final_dag.virtual_daa_score,
        "final_pruning_point": final_dag.pruning_point_hash.to_string(),
    });
    std::fs::write(logs.join("crashed-relay.json"), serde_json::to_string_pretty(&result).unwrap()).unwrap();
}

async fn forward_peer(listener: Arc<TcpListener>) -> std::io::Result<()> {
    loop {
        let (mut downstream, _) = listener.accept().await?;
        if let Ok(mut upstream) = TcpStream::connect("127.0.0.1:19111").await {
            // At most one forwarded session, with no queue of forwarding tasks.
            let _ = copy_bidirectional(&mut downstream, &mut upstream).await;
        }
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "requires a built kaspad binary and isolated Linux runner"]
async fn phase6_loopback_cli_live_peer_reconnect() {
    let binary = std::env::var_os("KASCADE_CLI_KASPAD").unwrap();
    let binary = Path::new(&binary);
    let logs = std::env::var_os("KASCADE_CLI_LOGS").unwrap();
    let logs = Path::new(&logs);
    let data = tempfile::tempdir().unwrap();
    let params = logs.join("native-pow-params.json");
    std::fs::write(&params, r#"{"skip_proof_of_work":false,"shielded_coinbase":false}"#).unwrap();
    let options = NodeOptions { params: Some(&params), ..Default::default() };
    let listener = Arc::new(TcpListener::bind("127.0.0.1:0").await.unwrap());
    let follower_options = NodeOptions { upstream_port: Some(listener.local_addr().unwrap().port()), ..options };
    let mut bridge = JoinSet::new();
    bridge.spawn(forward_peer(listener.clone()));

    let mut a = Node::start(binary, data.path(), logs, 1, "a-reconnect", true, options);
    let a_rpc = connect(19110).await;
    let mut b = Node::start(binary, data.path(), logs, 2, "b-reconnect", false, options);
    let b_rpc = connect(19210).await;
    let mut c = Node::start(binary, data.path(), logs, 3, "c-reconnect", false, follower_options);
    let c_rpc = connect(19310).await;
    expect_peers(&a_rpc, 2).await;
    expect_peers(&c_rpc, 1).await;
    for client in [&a_rpc, &b_rpc, &c_rpc] {
        expect_tip(client, SIMNET_GENESIS.hash).await;
    }

    let first = submit_real_pow_block(&a_rpc, true).await;
    expect_tip(&a_rpc, first).await;
    expect_tip(&b_rpc, first).await;
    let before = expect_tip(&c_rpc, first).await;
    record_node_metrics(&c_rpc, "c", "before_partition").await;

    let partition_started = Instant::now();
    bridge.shutdown().await;
    expect_peers(&a_rpc, 1).await;
    expect_peers(&c_rpc, 0).await;
    let mut tip = first;
    for _ in 0..3 {
        tip = submit_real_pow_block(&a_rpc, false).await;
        expect_tip(&a_rpc, tip).await;
        expect_tip(&b_rpc, tip).await;
    }
    let isolated = c_rpc.get_block_dag_info().await.unwrap();
    assert_eq!(isolated.sink, first);
    assert_eq!(isolated.block_count, before.block_count);
    assert!(c.0.try_wait().unwrap().is_none(), "follower must stay alive during link interruption");

    let forwarding_resumed = Instant::now();
    bridge.spawn(forward_peer(listener.clone()));
    expect_peers(&a_rpc, 2).await;
    expect_peers(&c_rpc, 1).await;
    let connected_after = forwarding_resumed.elapsed();
    let caught_up = expect_tip(&c_rpc, tip).await;
    let caught_up_after = forwarding_resumed.elapsed();
    assert!(caught_up_after >= connected_after);
    assert_eq!(caught_up.block_count, before.block_count + 3);
    for peer in [&a_rpc, &b_rpc] {
        let dag = expect_tip(peer, tip).await;
        assert_eq!(dag.block_count, caught_up.block_count);
        assert_eq!(dag.pruning_point_hash, caught_up.pruning_point_hash);
        assert_eq!(dag.virtual_daa_score, caught_up.virtual_daa_score);
    }
    for (name, client) in [("a", &a_rpc), ("b", &b_rpc), ("c", &c_rpc)] {
        record_node_metrics(client, name, "reconnected").await;
    }

    c_rpc.disconnect().await.unwrap();
    c.stop().await;
    bridge.shutdown().await;
    expect_peers(&a_rpc, 1).await;
    let reopen_started = Instant::now();
    let mut c = Node::start(binary, data.path(), logs, 3, "c-reconnect-reopen", false, follower_options);
    let c_rpc = connect(19310).await;
    expect_peers(&c_rpc, 0).await;
    let reopened = expect_tip(&c_rpc, tip).await;
    expect_peers(&c_rpc, 0).await;
    assert_eq!(reopened.block_count, caught_up.block_count);
    assert_eq!(reopened.pruning_point_hash, caught_up.pruning_point_hash);
    assert_eq!(reopened.virtual_daa_score, caught_up.virtual_daa_score);
    let recovery = serde_json::json!({
        "interruption_ms": forwarding_resumed.duration_since(partition_started).as_millis(),
        "reconnect_ms": connected_after.as_millis(),
        "catch_up_ms": caught_up_after.as_millis(),
        "offline_reopen_ms": reopen_started.elapsed().as_millis(),
        "synced_blocks": caught_up.block_count - before.block_count,
        "final_tip": tip.to_string(),
    });
    eprintln!("phase6_peer_recovery,{recovery}");

    for client in [&a_rpc, &b_rpc, &c_rpc] {
        client.disconnect().await.unwrap();
    }
    c.stop().await;
    b.stop().await;
    a.stop().await;
}
