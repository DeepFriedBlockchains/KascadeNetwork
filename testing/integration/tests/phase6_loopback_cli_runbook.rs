#![cfg(target_os = "linux")]

use kaspa_addresses::{Address, Version};
use kaspa_consensus_core::{
    config::{
        genesis::{SIMNET_GENESIS, TESTNET_GENESIS},
        params::BlockrateParams,
    },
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
    net::SocketAddr,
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

#[derive(Clone, Copy, Default)]
struct DiscoveryOptions<'a> {
    bootstrap: Option<SocketAddr>,
    outbound_target: usize,
    native_params: Option<&'a Path>,
    mine_unsynced: bool,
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
        Self::spawn(command, logs, label)
    }

    fn start_discovery(binary: &Path, data_root: &Path, logs: &Path, index: u16, label: &str, options: DiscoveryOptions<'_>) -> Self {
        let base_port = 19_000 + index * 100;
        let mut command = Command::new(binary);
        command
            .args(["--simnet", "--nodnsseed", "--disable-upnp"])
            .arg(format!("--appdir={}", data_root.join(format!("node-{index}")).display()))
            .arg(format!("--listen=10.203.0.{}:{}", 10 + index, base_port + 11))
            .arg(format!("--rpclisten=127.0.0.1:{}", base_port + 10))
            .arg(format!("--outpeers={}", options.outbound_target));
        if let Some(bootstrap) = options.bootstrap {
            command.arg(format!("--addpeer={bootstrap}"));
        }
        if let Some(params) = options.native_params {
            command.arg(format!("--override-params-file={}", params.display()));
        }
        if options.mine_unsynced {
            command.arg("--enable-unsynced-mining");
        }
        Self::spawn(command, logs, label)
    }

    fn spawn(mut command: Command, logs: &Path, label: &str) -> Self {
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
    connect_endpoint(SocketAddr::from(([127, 0, 0, 1], rpc_port))).await
}

async fn connect_endpoint(endpoint: SocketAddr) -> GrpcClient {
    timeout(Duration::from_secs(60), async {
        loop {
            if let Ok(client) = GrpcClient::connect_with_args(
                NotificationMode::Direct,
                format!("grpc://{endpoint}"),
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
    .unwrap_or_else(|_| panic!("gRPC did not start at {endpoint}"))
}

async fn connect_routed_peers() -> (GrpcClient, GrpcClient, GrpcClient) {
    let namespace = std::env::var_os("KASCADE_CLI_ROUTED_NAMESPACE").expect("start via the routed-links namespace script");
    assert_eq!(std::fs::read_link("/proc/self/ns/net").unwrap().as_os_str(), namespace);
    let (leader, first, second) = tokio::join!(
        connect(19110),
        connect_endpoint("10.203.11.2:19210".parse().unwrap()),
        connect_endpoint("10.203.12.2:19310".parse().unwrap())
    );
    expect_peers(&leader, 2).await;
    expect_outbound_peers(&first, &["10.203.11.1:19111".parse().unwrap()]).await;
    expect_outbound_peers(&second, &["10.203.12.1:19111".parse().unwrap()]).await;
    for client in [&leader, &first, &second] {
        assert_eq!(client.get_current_network().await.unwrap(), NetworkType::Simnet);
        expect_tip(client, SIMNET_GENESIS.hash).await;
    }
    (leader, first, second)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "requires three isolated namespace-linked Simnet daemons"]
async fn phase6_native_blocks_converge_over_distinct_namespace_links() {
    let (leader, first, second) = connect_routed_peers().await;
    for sequence in 1..=12 {
        let started = Instant::now();
        let hash = submit_real_pow_block(&leader, false).await;
        let (leader_tip, first_tip, second_tip) =
            tokio::join!(expect_tip(&leader, hash), expect_tip(&first, hash), expect_tip(&second, hash));
        for tip in [&leader_tip, &first_tip, &second_tip] {
            assert_eq!(tip.virtual_daa_score, sequence);
            assert_eq!(tip.pruning_point_hash, SIMNET_GENESIS.hash);
        }
        eprintln!(
            "phase6_routed_native_block: sequence={sequence} hash={hash} all_tips_observed_ms={}",
            started.elapsed().as_millis()
        );
        sleep(Duration::from_millis(200)).await;
    }
    expect_peers(&leader, 2).await;
    expect_outbound_peers(&first, &["10.203.11.1:19111".parse().unwrap()]).await;
    expect_outbound_peers(&second, &["10.203.12.1:19111".parse().unwrap()]).await;
}

/// Sustained native 5-BPS mining on the hub while six readers poll `getBlockDagInfo` on all
/// three namespace-linked nodes. The first leaf's P2P link carries netem delay, jitter and loss
/// (`rpc-stress` driver mode). Every observation, on every node, must pair a sink with the
/// virtual DAA score of that sink on the linear chain (the #165 torn-read defect), and all
/// three nodes must converge on the final sink and DAA score.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "requires the isolated namespace rpc-stress driver"]
async fn phase6_rpc_snapshots_stay_coherent_under_sustained_native_load() {
    use std::{
        collections::{HashMap, HashSet},
        sync::atomic::{AtomicBool, Ordering},
    };
    const BLOCKS: u64 = 300;
    const PACING: Duration = Duration::from_millis(200);

    assert!(std::env::var_os("KASCADE_CLI_RPC_STRESS").is_some(), "start via the routed-links rpc-stress driver");
    let (leader, first, second) = connect_routed_peers().await;
    let endpoints: [(&str, SocketAddr); 3] = [
        ("hub", SocketAddr::from(([127, 0, 0, 1], 19110))),
        ("leaf11", "10.203.11.2:19210".parse().unwrap()),
        ("leaf12", "10.203.12.2:19310".parse().unwrap()),
    ];
    let base = leader.get_block_dag_info().await.unwrap().virtual_daa_score;
    let mut expected: HashMap<Hash, u64> = HashMap::from([(SIMNET_GENESIS.hash, base)]);

    let stop = Arc::new(AtomicBool::new(false));
    let mut readers = JoinSet::new();
    for (node, endpoint) in endpoints {
        for _ in 0..2 {
            let client = connect_endpoint(endpoint).await;
            let stop = stop.clone();
            readers.spawn(async move {
                let mut observed = Vec::new();
                while !stop.load(Ordering::Relaxed) {
                    let info = client.get_block_dag_info().await.unwrap();
                    observed.push((node, info.sink, info.virtual_daa_score));
                }
                observed
            });
        }
    }

    let started = Instant::now();
    let mut next_start = started;
    let mut tip = SIMNET_GENESIS.hash;
    for sequence in 1..=BLOCKS {
        sleep_until(next_start).await;
        next_start += PACING;
        tip = submit_real_pow_block(&leader, false).await;
        // The next template must extend this block so the chain, and each sink's DAA score, stay fixed.
        let state = expect_tip(&leader, tip).await;
        assert_eq!(state.virtual_daa_score, base + sequence);
        expected.insert(tip, base + sequence);
    }
    let mining = started.elapsed();
    let (leader_tip, first_tip, second_tip) =
        tokio::join!(expect_tip(&leader, tip), expect_tip(&first, tip), expect_tip(&second, tip));
    let converged = started.elapsed();
    stop.store(true, Ordering::Relaxed);

    for state in [&leader_tip, &first_tip, &second_tip] {
        assert_eq!(state.virtual_daa_score, base + BLOCKS);
        assert_eq!(state.pruning_point_hash, SIMNET_GENESIS.hash);
    }
    let mut observations: HashMap<&str, usize> = HashMap::new();
    let mut sinks: HashMap<&str, HashSet<Hash>> = HashMap::new();
    let mut torn = Vec::new();
    while let Some(reader) = readers.join_next().await {
        for (node, sink, daa_score) in reader.unwrap() {
            *observations.entry(node).or_default() += 1;
            sinks.entry(node).or_default().insert(sink);
            if expected.get(&sink) != Some(&daa_score) {
                torn.push((node, sink, daa_score, expected.get(&sink).copied()));
            }
        }
    }
    let bps = BLOCKS as f64 / mining.as_secs_f64();
    eprintln!(
        "phase6_rpc_snapshot_stress: blocks={BLOCKS} mining_s={:.3} submitted_bps={bps:.6} converged_s={:.3} observations={observations:?} distinct_sinks={:?} torn={}",
        mining.as_secs_f64(),
        converged.as_secs_f64(),
        sinks.iter().map(|(node, set)| (*node, set.len())).collect::<HashMap<_, _>>(),
        torn.len()
    );
    // Fail closed if the readers on any node did not overlap most of the virtual commits.
    for (node, _) in endpoints {
        let seen = sinks.get(node).map_or(0, HashSet::len) as u64;
        assert!(seen > BLOCKS / 2, "{node} readers observed only {seen} distinct sinks");
    }
    assert!(torn.is_empty(), "incoherent getBlockDagInfo snapshots (node, sink, daa, expected): {:?}", &torn[..torn.len().min(10)]);
    assert!(bps > 4.5 && bps <= 5.05, "native pacing drifted from 5 BPS: {bps}");
    expect_peers(&leader, 2).await;
    expect_outbound_peers(&first, &["10.203.11.1:19111".parse().unwrap()]).await;
    expect_outbound_peers(&second, &["10.203.12.1:19111".parse().unwrap()]).await;
}

async fn set_routed_impairment(control: &Path, request: &str, confirmation: &str) {
    std::fs::write(control.join(request), []).unwrap();
    let ready = control.join(confirmation);
    timeout(Duration::from_secs(15), async {
        while !ready.exists() {
            sleep(Duration::from_millis(25)).await;
        }
    })
    .await
    .unwrap_or_else(|_| panic!("network namespace did not acknowledge {request}"));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "requires the isolated namespace impairment driver"]
async fn phase6_native_blocks_recover_over_impaired_namespace_link() {
    let control = std::env::var_os("KASCADE_CLI_IMPAIRMENT_CONTROL").expect("start via the routed-links impairment driver");
    let control = Path::new(&control);
    let (leader, impaired, unaffected) = connect_routed_peers().await;
    let anchor = submit_real_pow_block(&leader, false).await;
    for client in [&leader, &impaired, &unaffected] {
        assert_eq!(expect_tip(client, anchor).await.virtual_daa_score, 1);
    }

    let constrained_recovery = std::env::var_os("KASCADE_CLI_CONSTRAINED_RECOVERY").is_some();
    let missed_blocks = if constrained_recovery { 20 } else { 3 };
    let expected_recovered_daa = 1 + missed_blocks;
    set_routed_impairment(control, "pause-requested", "paused").await;
    let mut missed = Vec::new();
    for sequence in 2..=expected_recovered_daa {
        let hash = submit_real_pow_block(&leader, false).await;
        assert_eq!(expect_tip(&unaffected, hash).await.virtual_daa_score, sequence);
        let follower = impaired.get_block_dag_info().await.unwrap();
        assert_eq!(follower.sink, anchor, "the impaired peer advanced with P2P traffic blocked");
        assert_eq!(follower.virtual_daa_score, 1);
        missed.push(hash);
    }
    let start = Instant::now();
    set_routed_impairment(control, "resume-requested", "resumed").await;
    let tip = *missed.last().unwrap();
    let recovered = expect_tip(&impaired, tip).await;
    assert_eq!(recovered.virtual_daa_score, expected_recovered_daa);
    let recovery_ms = start.elapsed().as_millis();
    for client in [&leader, &impaired, &unaffected] {
        let chain = client.get_virtual_chain_from_block(anchor, false, None).await.unwrap();
        assert!(chain.removed_chain_block_hashes.is_empty());
        assert_eq!(chain.added_chain_block_hashes, missed);
    }
    let post_recovery = submit_real_pow_block(&leader, false).await;
    for client in [&leader, &impaired, &unaffected] {
        let state = expect_tip(client, post_recovery).await;
        assert_eq!(state.virtual_daa_score, expected_recovered_daa + 1);
        assert_eq!(state.pruning_point_hash, SIMNET_GENESIS.hash);
    }
    expect_outbound_peers(&impaired, &["10.203.11.1:19111".parse().unwrap()]).await;
    eprintln!(
        "phase6_impaired_native_link: constrained_recovery={constrained_recovery} anchor={anchor} recovered_hashes={missed:?} observed_recovery_ms={recovery_ms} relayed={post_recovery}"
    );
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

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "requires a built kaspad binary and exclusive loopback ports"]
async fn phase6_loopback_rejects_cross_network_handshakes_in_both_directions() {
    let binary = std::env::var_os("KASCADE_CLI_KASPAD").unwrap();
    let log_dir = std::env::var_os("KASCADE_CLI_LOGS").unwrap();
    let logs = Path::new(&log_dir);
    let data_dir = tempfile::tempdir().unwrap();
    let start = |label: &str, rpc_port, p2p_port, peer_port, network_args: &[&str]| {
        let mut command = Command::new(&binary);
        command
            .args(network_args)
            .args(["--nodnsseed", "--disable-upnp", "--outpeers=0"])
            .arg(format!("--appdir={}", data_dir.path().join(label).display()))
            .arg(format!("--rpclisten=127.0.0.1:{rpc_port}"))
            .arg(format!("--listen=127.0.0.1:{p2p_port}"))
            .arg(format!("--addpeer=127.0.0.1:{peer_port}"));
        Node::spawn(command, logs, label)
    };
    let mut simnet = start("simnet", 19110, 19111, 19211, &["--simnet"]);
    let mut testnet = start("testnet-10", 19210, 19211, 19111, &["--testnet", "--netsuffix=10"]);
    let (simnet_rpc, testnet_rpc) = tokio::join!(connect(19110), connect(19210));
    assert_eq!(simnet_rpc.get_current_network().await.unwrap(), NetworkType::Simnet);
    assert_eq!(testnet_rpc.get_current_network().await.unwrap(), NetworkType::Testnet);

    let expected = [
        ("simnet", "Network mismatch - local: zkas-simnet, remote: zkas-testnet-10"),
        ("testnet-10", "Network mismatch - local: zkas-testnet-10, remote: zkas-simnet"),
    ];
    // Each inbound warning requires a connection initiated by the other daemon.
    // This distinguishes bilateral rejection from an unreachable peer or one failed dial.
    timeout(Duration::from_secs(75), async {
        loop {
            if expected.iter().all(|(label, reason)| {
                std::fs::read_to_string(logs.join(format!("{label}.log")))
                    .unwrap()
                    .lines()
                    .any(|line| line.contains("handshake failed for inbound peer") && line.contains(*reason))
            }) {
                break;
            }
            sleep(Duration::from_millis(100)).await;
        }
    })
    .await
    .expect("both daemons must log the inbound network mismatch");
    for (rpc, genesis) in [(&simnet_rpc, SIMNET_GENESIS.hash), (&testnet_rpc, TESTNET_GENESIS.hash)] {
        expect_peers(rpc, 0).await;
        expect_tip(rpc, genesis).await;
    }
    eprintln!(
        "phase6_cross_network: Simnet and Testnet-10 rejected each other's inbound handshakes and retained distinct genesis tips"
    );
    simnet.stop().await;
    testnet.stop().await;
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

async fn expect_dag_state(client: &GrpcClient, tip: Hash, daa_score: u64, pruning_point: Hash) {
    let expected = (tip, daa_score, pruning_point);
    let mut last_seen = None;
    timeout(Duration::from_secs(60), async {
        loop {
            let info = client.get_block_dag_info().await.unwrap();
            let observed = (info.sink, info.virtual_daa_score, info.pruning_point_hash);
            if observed == expected {
                return;
            }
            last_seen = Some(observed);
            sleep(Duration::from_millis(100)).await;
        }
    })
    .await
    .unwrap_or_else(|_| panic!("DAG state did not converge: expected {expected:?}, last observed {last_seen:?}"));
}

async fn expect_known_peer(client: &GrpcClient, address: RpcPeerAddress) {
    timeout(Duration::from_secs(15), async {
        loop {
            if client.get_peer_addresses().await.unwrap().known_addresses.contains(&address) {
                return;
            }
            sleep(Duration::from_millis(100)).await;
        }
    })
    .await
    .unwrap_or_else(|_| panic!("address book did not learn {address}"));
}

async fn expect_outbound_peers(client: &GrpcClient, addresses: &[SocketAddr]) {
    let mut last_seen = Vec::new();
    timeout(Duration::from_secs(75), async {
        loop {
            let peers = client.get_connected_peer_info().await.unwrap().peer_info;
            last_seen = peers.iter().filter(|peer| peer.is_outbound).map(|peer| peer.address).collect();
            if last_seen.len() == addresses.len() && addresses.iter().all(|address| last_seen.contains(&(*address).into())) {
                return;
            }
            sleep(Duration::from_millis(100)).await;
        }
    })
    .await
    .unwrap_or_else(|_| panic!("outbound peers did not converge: expected {addresses:?}, last observed {last_seen:?}"));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "requires the isolated private-peer Linux network namespace and built kaspad"]
async fn phase6_private_peer_discovery() {
    run_private_peer_discovery(DiscoveryScenario::Handshake).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "requires the isolated private-peer Linux network namespace and built kaspad"]
async fn phase6_private_discovered_peer_reconnect() {
    run_private_peer_discovery(DiscoveryScenario::Reconnect).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "requires the isolated private-peer Linux network namespace and built kaspad"]
async fn phase6_private_discovered_peer_native_catchup() {
    run_private_peer_discovery(DiscoveryScenario::NativeCatchup).await;
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum DiscoveryScenario {
    Handshake,
    Reconnect,
    NativeCatchup,
}

async fn run_private_peer_discovery(scenario: DiscoveryScenario) {
    let namespace = std::env::var_os("KASCADE_CLI_DISCOVERY_NAMESPACE").expect("start via the private discovery namespace script");
    assert_eq!(std::fs::read_link("/proc/self/ns/net").unwrap().as_os_str(), namespace);
    let binary = std::env::var_os("KASCADE_CLI_KASPAD").unwrap();
    let log_dir = std::env::var_os("KASCADE_CLI_LOGS").unwrap();
    let (binary, logs) = (Path::new(&binary), Path::new(&log_dir));
    let data = tempfile::tempdir().unwrap();
    let (hub, advertised) = ("10.203.0.11:19111".parse::<SocketAddr>().unwrap(), "10.203.0.12:19211".parse::<SocketAddr>().unwrap());
    let params_file = data.path().join("native-pow-params.json");
    let native_params = (scenario == DiscoveryScenario::NativeCatchup).then(|| {
        std::fs::write(&params_file, r#"{"skip_proof_of_work":false,"shielded_coinbase":false}"#).unwrap();
        params_file.as_path()
    });
    let b_options = DiscoveryOptions { native_params, mine_unsynced: native_params.is_some(), ..Default::default() };
    let a_options = DiscoveryOptions { bootstrap: Some(advertised), native_params, ..Default::default() };
    let c_options = DiscoveryOptions { bootstrap: Some(hub), outbound_target: 2, native_params, ..Default::default() };

    let mut b = Node::start_discovery(binary, data.path(), logs, 2, "b", b_options);
    let b_rpc = connect(19210).await;
    let mut a = Node::start_discovery(binary, data.path(), logs, 1, "a", a_options);
    let a_rpc = connect(19110).await;
    expect_known_peer(&a_rpc, advertised.into()).await;

    // A is the only bootstrap input to C and C starts with no saved address book.
    assert!(!data.path().join("node-3").exists());
    let mut c = Node::start_discovery(binary, data.path(), logs, 3, "c-discovery", c_options);
    let c_rpc = connect(19310).await;
    expect_known_peer(&c_rpc, advertised.into()).await;
    expect_outbound_peers(&c_rpc, &[hub, advertised]).await;
    for client in [&a_rpc, &b_rpc, &c_rpc] {
        assert_eq!(client.get_current_network().await.unwrap(), NetworkType::Simnet);
        assert_eq!(expect_tip(client, SIMNET_GENESIS.hash).await.pruning_point_hash, SIMNET_GENESIS.hash);
    }
    eprintln!("phase6_private_discovery: C learned {advertised} through {hub} and handshook outbound with both in Simnet");

    if scenario != DiscoveryScenario::Handshake {
        b_rpc.disconnect().await.unwrap();
        b.stop().await;
        expect_outbound_peers(&c_rpc, &[hub]).await;
        a_rpc.disconnect().await.unwrap();
        a.stop().await;
        expect_outbound_peers(&c_rpc, &[]).await;
        expect_known_peer(&c_rpc, advertised.into()).await;

        // With A offline, only C can initiate the B connection from its learned address.
        let restarted = Instant::now();
        let mut b = Node::start_discovery(binary, data.path(), logs, 2, "b-reopen", b_options);
        let b_rpc = connect(19210).await;
        expect_outbound_peers(&c_rpc, &[advertised]).await;
        let reconnect_ms = restarted.elapsed().as_millis();
        let before_offline = if scenario == DiscoveryScenario::NativeCatchup {
            let anchor = submit_real_pow_block(&b_rpc, false).await;
            expect_tip(&b_rpc, anchor).await;
            expect_tip(&c_rpc, anchor).await;
            anchor
        } else {
            SIMNET_GENESIS.hash
        };
        c_rpc.disconnect().await.unwrap();
        c.stop().await;
        expect_peers(&b_rpc, 0).await;

        let mut offline_hashes = Vec::new();
        if scenario == DiscoveryScenario::NativeCatchup {
            for _ in 0..6 {
                let hash = submit_real_pow_block(&b_rpc, false).await;
                expect_tip(&b_rpc, hash).await;
                offline_hashes.push(hash);
            }
            expect_peers(&b_rpc, 0).await;
        }

        // Reopening C with the unchanged, unavailable A seed requires the saved peerstore.
        let restarted = Instant::now();
        let mut c = Node::start_discovery(binary, data.path(), logs, 3, "c-reopen", c_options);
        let c_rpc = connect(19310).await;
        expect_known_peer(&c_rpc, advertised.into()).await;
        expect_outbound_peers(&c_rpc, &[advertised]).await;
        let peerstore_reopen_ms = restarted.elapsed().as_millis();
        if let Some(&tip) = offline_hashes.last() {
            let recovered = expect_tip(&c_rpc, tip).await;
            let catchup_ms = restarted.elapsed().as_millis();
            let source = expect_tip(&b_rpc, tip).await;
            assert_eq!(recovered.virtual_daa_score, source.virtual_daa_score);
            assert_eq!(recovered.pruning_point_hash, source.pruning_point_hash);
            for client in [&b_rpc, &c_rpc] {
                let chain = client.get_virtual_chain_from_block(before_offline, false, None).await.unwrap();
                assert!(chain.removed_chain_block_hashes.is_empty());
                assert_eq!(chain.added_chain_block_hashes, offline_hashes);
            }
            let relayed = submit_real_pow_block(&b_rpc, false).await;
            let expected_score = source.virtual_daa_score + 1;
            for client in [&b_rpc, &c_rpc] {
                expect_dag_state(client, relayed, expected_score, source.pruning_point_hash).await;
            }
            expect_outbound_peers(&c_rpc, &[advertised]).await;
            eprintln!(
                "phase6_private_discovered_peer_native_catchup: bootstrap={hub} source={advertised} anchor={before_offline} recovered_hashes={offline_hashes:?} relayed={relayed} catchup_ms={catchup_ms}"
            );
        }
        for client in [&b_rpc, &c_rpc] {
            assert_eq!(client.get_current_network().await.unwrap(), NetworkType::Simnet);
            if scenario == DiscoveryScenario::Reconnect {
                assert_eq!(expect_tip(client, SIMNET_GENESIS.hash).await.pruning_point_hash, SIMNET_GENESIS.hash);
            }
            client.disconnect().await.unwrap();
        }
        c.stop().await;
        b.stop().await;
        eprintln!(
            "phase6_private_discovered_peer_reconnect: C reconnected outbound to {advertised} without its sole bootstrap {hub}; reconnect_ms={reconnect_ms}, peerstore_reopen_ms={peerstore_reopen_ms}"
        );
        return;
    }

    for client in [&a_rpc, &b_rpc, &c_rpc] {
        client.disconnect().await.unwrap();
    }
    c.stop().await;
    a.stop().await;
    b.stop().await;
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

async fn mine_paced_crashed_relay_blocks(leader: &GrpcClient, count: u32, mut tip: Hash) -> (Vec<Hash>, Duration) {
    let mut blocks = Vec::with_capacity(count as usize);
    let mut next_start = Instant::now();
    let mut accepted = next_start;
    let mut first_accepted = accepted;
    let mut first_mining_start = accepted;
    for sequence in 1..=count {
        let scheduled_start = next_start;
        let ready_to_sleep = Instant::now();
        sleep_until(scheduled_start).await;
        let mine_started = Instant::now();
        let block = timeout(Duration::from_secs(15), submit_real_pow_block(leader, false))
            .await
            .unwrap_or_else(|_| panic!("crashed-relay block {sequence} could not be mined and submitted within 15 seconds"));
        assert_ne!(tip, block);
        tip = block;
        blocks.push(block);
        accepted = Instant::now();
        next_start = mine_started + Duration::from_millis(200);
        if sequence == 1 {
            first_accepted = accepted;
            first_mining_start = mine_started;
        }
        let leader_dag = expect_tip(leader, tip).await;
        let leader_selection = accepted.elapsed();
        let observation = serde_json::json!({
            "phase": "crashed-relay",
            "sequence": sequence,
            "tip": tip.to_string(),
            "accepted_since_phase_start_ms": accepted.duration_since(first_accepted).as_millis(),
            "mining_started_since_phase_start_ms": mine_started.duration_since(first_mining_start).as_millis(),
            "mine_and_submit_ms": accepted.duration_since(mine_started).as_millis(),
            "start_deadline_lateness_us": mine_started.saturating_duration_since(scheduled_start).as_micros(),
            "ready_before_deadline_us": scheduled_start.saturating_duration_since(ready_to_sleep).as_micros(),
            "ready_after_deadline_us": ready_to_sleep.saturating_duration_since(scheduled_start).as_micros(),
            "leader_rpc_selected_us": leader_selection.as_micros(),
            "follower_rpc_selected_in_poll_order_us": [],
            "all_expected_nodes_selected_ms": accepted.elapsed().as_millis(),
            "leader_rpc_difficulty": leader_dag.difficulty,
            "virtual_daa_score": leader_dag.virtual_daa_score,
        });
        eprintln!("phase6_native_paced_block,{observation}");
    }
    (blocks, accepted.duration_since(first_accepted))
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
    let (missed, offline_span) = mine_paced_crashed_relay_blocks(&a_rpc, OFFLINE_BLOCKS, anchor).await;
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
