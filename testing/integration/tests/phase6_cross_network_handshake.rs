#![cfg(target_os = "linux")]

use kaspa_consensus_core::{
    config::genesis::{SIMNET_GENESIS, TESTNET_GENESIS},
    network::NetworkType,
};
use kaspa_grpc_client::GrpcClient;
use kaspa_hashes::Hash;
use kaspa_rpc_core::{GetBlockDagInfoResponse, api::rpc::RpcApi, notify::mode::NotificationMode};
use std::{
    fs::File,
    path::Path,
    process::{Child, Command},
    time::Duration,
};
use tokio::time::{sleep, timeout};

// Extracted from the process harness qualified in PR #109 (18c72dc).
struct Node(Child);

impl Node {
    fn spawn(mut command: Command, logs: &Path, label: &str) -> Self {
        let log = File::create(logs.join(format!("{label}.log"))).unwrap();
        command.stdout(log.try_clone().unwrap()).stderr(log);
        eprintln!("starting {label}: {command:?}");
        Self(command.spawn().unwrap())
    }

    async fn stop(&mut self) {
        let pid = self.0.id().to_string();
        assert!(Command::new("kill").args(["-INT", &pid]).status().unwrap().success());
        let status = timeout(Duration::from_secs(30), async {
            loop {
                if let Some(status) = self.0.try_wait().unwrap() {
                    return status;
                }
                sleep(Duration::from_millis(100)).await;
            }
        })
        .await
        .expect("kaspad did not exit after SIGINT");
        assert!(status.success(), "kaspad exited with {status}");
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
