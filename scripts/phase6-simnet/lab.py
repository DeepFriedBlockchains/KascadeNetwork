#!/usr/bin/env python3
"""Launch packaged native Simnet inside an isolated Linux lab."""

import argparse
import ipaddress
import json
import os
from pathlib import Path
import socket
import subprocess


ROOT = Path(__file__).resolve().parent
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
        str(ROOT / "bin/kaspad"), "--simnet", "--nodnsseed", "--disable-upnp",
        f"--override-params-file={ROOT / 'native-pow.json'}",
        f"--listen={args.p2p}", f"--rpclisten={rpc}",
        f"--appdir={Path(args.data).resolve()}", "--perf-metrics",
        "--perf-metrics-interval-sec=5",
    ]
    if args.peer is None:
        command.append("--outpeers=0")
    else:
        command.append(f"--connect={args.peer}")
    return command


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
    args = parser.parse_args()
    if args.bootstrap_mining and (
        args.action not in {"profile", "start"} or args.peer is not None
        or not ipaddress.IPv4Address(args.p2p.split(":")[0]).is_loopback
    ):
        parser.error("--bootstrap-mining requires a peerless loopback profile or start")
    rpc = f"127.0.0.1:{args.rpc_port}"
    # Keep inherited daemon options from changing the packaged network profile.
    environment = {name: value for name, value in os.environ.items() if name in {"HOME", "PATH", "LANG"}}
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
            str(ROOT / "bin/zkas-miner"), "--rpc-server", rpc,
            "--mining-address", args.mining_address, "--threads", "1",
        ]
        os.execve(command[0], command, environment)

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
        os.execve(command[0], command, environment)


if __name__ == "__main__":
    main()
