#!/usr/bin/env python3
"""Launch packaged native Simnet inside an isolated Linux lab."""

import argparse
import ipaddress
import json
import os
from pathlib import Path
import signal
import socket
import subprocess
import sys


ROOT = Path(__file__).resolve().parent
WINDOWS = os.name == "nt"
EXE = ".exe" if WINDOWS else ""
# Variables a Windows process needs to start; never daemon options.
WINDOWS_ENVIRONMENT = {"SYSTEMROOT", "SYSTEMDRIVE", "WINDIR", "USERPROFILE", "APPDATA", "LOCALAPPDATA", "TEMP", "TMP", "PATHEXT"}
LAB_NETWORKS = tuple(ipaddress.ip_network(network) for network in (
    "127.0.0.0/8", "10.0.0.0/8", "172.16.0.0/12", "192.168.0.0/16"
))


def port(value):
    number = int(value)
    if not 1024 <= number <= 65535:
        raise argparse.ArgumentTypeError("port must be in 1024..65535")
    return number


def endpoint(value):
    try:
        host, separator, number = value.rpartition(":")
        if not separator:
            raise ValueError
        address = ipaddress.IPv4Address(host)
        if not any(address in network for network in LAB_NETWORKS):
            raise ValueError
        return f"{address}:{port(number)}"
    except (ValueError, argparse.ArgumentTypeError):
        raise argparse.ArgumentTypeError("endpoint must be loopback or RFC1918 IPv4 with an explicit unprivileged port")


def daemon_args(args, rpc):
    command = [
        str(ROOT / f"bin/kaspad{EXE}"), "--simnet", "--nodnsseed", "--disable-upnp",
        f"--override-params-file={ROOT / 'native-pow.json'}",
        f"--listen={args.p2p}", f"--rpclisten={rpc}",
        f"--appdir={Path(args.data).resolve()}", "--perf-metrics",
        "--perf-metrics-interval-sec=5",
    ]
    if args.utxoindex:
        command.append("--utxoindex")
    if args.json_rpc_port is not None:
        command.append(f"--rpclisten-json=127.0.0.1:{args.json_rpc_port}")
    if args.peer is None:
        command.append("--outpeers=0")
    else:
        command.append(f"--connect={args.peer}")
    return command


def replace_process(command, environment):
    """Become the daemon or miner on POSIX; on Windows supervise it and forward console breaks."""
    if not WINDOWS:
        os.execve(command[0], command, environment)
    # The child shares this console process group, so it receives Ctrl+C / Ctrl+Break directly.
    signal.signal(signal.SIGINT, signal.SIG_IGN)
    signal.signal(signal.SIGBREAK, signal.SIG_IGN)
    sys.exit(subprocess.call(command, env=environment))


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("action", choices=("profile", "start", "health", "mine"))
    parser.add_argument("--data", default="./simnet-data")
    parser.add_argument("--rpc-port", default=19110, type=port)
    parser.add_argument("--p2p", default="127.0.0.1:19111", type=endpoint)
    parser.add_argument("--peer", type=endpoint)
    parser.add_argument(
        "--bootstrap-mining", action="store_true",
        help="allow mining from stale genesis on a peerless loopback lab node",
    )
    parser.add_argument("--mining-address")
    parser.add_argument("--miner-threads", type=int, default=1, choices=range(1, 65), metavar="1..64",
                        help="CPU threads for the bundled miner (default 1)")
    parser.add_argument(
        "--json-rpc-port", type=port,
        help="also serve JSON wRPC on 127.0.0.1:PORT (desktop wallet)",
    )
    parser.add_argument(
        "--utxoindex", action="store_true",
        help="maintain the UTXO index needed for address balance queries (wallet testing)",
    )
    args = parser.parse_args()
    if args.bootstrap_mining and (
        args.action not in {"profile", "start"} or args.peer is not None
        or not ipaddress.IPv4Address(args.p2p.split(":")[0]).is_loopback
    ):
        parser.error("--bootstrap-mining requires a peerless loopback profile or start")
    rpc = f"127.0.0.1:{args.rpc_port}"
    # Keep inherited daemon options from changing the packaged network profile.
    allowed = {"HOME", "PATH", "LANG"} | (WINDOWS_ENVIRONMENT if WINDOWS else set())
    environment = {name: value for name, value in os.environ.items() if name.upper() in allowed}
    if args.action == "health":
        try:
            with socket.create_connection(("127.0.0.1", args.rpc_port), timeout=2):
                print(json.dumps({"grpc_tcp_listener": "reachable", "rpc": rpc}))
        except OSError as error:
            parser.exit(1, f"gRPC TCP listener unavailable: {error}\n")
        return
    if args.action == "mine":
        if not args.mining_address:
            parser.error("mine requires --mining-address with a disposable Simnet payout address")
        command = [
            str(ROOT / f"bin/kascade-miner{EXE}"), "--rpc-server", rpc,
            "--mining-address", args.mining_address, "--threads", str(args.miner_threads),
        ]
        replace_process(command, environment)

    command = daemon_args(args, rpc)
    if args.bootstrap_mining:
        command.append("--enable-unsynced-mining")
    output = subprocess.check_output(
        [*command, "--inspect-network-profile"], env=environment, text=True, timeout=10
    )
    profile = json.loads(output)
    expected = {
        "network_id": "simnet", "skip_proof_of_work": False,
        "shielded_coinbase": False, "dns_seeding_enabled": False,
        "grpc_enabled": True, "unsafe_rpc_enabled": False,
    }
    if any(profile.get(key) != value for key, value in expected.items()):
        parser.exit(1, "effective daemon profile does not match the native Simnet pack\n")
    if args.action == "profile":
        print(output, end="")
    else:
        replace_process(command, environment)


if __name__ == "__main__":
    main()
