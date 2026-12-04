#!/usr/bin/env python3
"""Read the selected DAG state from a packaged Simnet node's local gRPC listener."""

import argparse
import json
from pathlib import Path
import re
import struct
import subprocess


FRAME = struct.Struct(">BI")


def request(proto):
    return subprocess.run(
        ["protoc", "-I", str(proto), "--encode=protowire.KaspadRequest", str(proto / "messages.proto")],
        input=b"id: 1 getBlockDagInfoRequest {}", capture_output=True, check=True, timeout=5,
    ).stdout


def dag(proto, body, rpc_port):
    frame = subprocess.run(
        [
            "curl", "--noproxy", "*", "--http2-prior-knowledge", "--fail", "--silent", "--show-error",
            "--max-time", "2", "-H", "Content-Type: application/grpc", "-H", "TE: trailers",
            "--data-binary", "@-", f"http://127.0.0.1:{rpc_port}/protowire.RPC/MessageStream",
        ],
        input=FRAME.pack(0, len(body)) + body, capture_output=True, check=True, timeout=3,
    ).stdout
    if len(frame) < FRAME.size or FRAME.unpack_from(frame) != (0, len(frame) - FRAME.size):
        raise RuntimeError("expected one complete and uncompressed gRPC response")
    reply = subprocess.run(
        ["protoc", "-I", str(proto), "--decode=protowire.KaspadResponse", str(proto / "messages.proto")],
        input=frame[FRAME.size:], capture_output=True, check=True, timeout=5,
    ).stdout.decode("utf-8")
    if not re.search(r"(?m)^id: 1$", reply) or "error {" in reply:
        raise RuntimeError(f"unexpected DAG response: {reply}")
    result = dict(re.findall(r'(?m)^  (networkName|sink|pruningPointHash): "([^"]+)"$', reply))
    if result.keys() != {"networkName", "sink", "pruningPointHash"}:
        raise RuntimeError(f"missing DAG commitments: {reply}")
    daa = re.search(r"(?m)^  virtualDaaScore: (\d+)$", reply)
    result["virtualDaaScore"] = int(daa.group(1)) if daa else 0
    return result


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("proto", type=Path, help="gRPC proto directory from the pinned checkout")
    parser.add_argument("--rpc-port", type=int, default=19110)
    args = parser.parse_args()
    if not 1024 <= args.rpc_port <= 65535:
        parser.error("--rpc-port must be in 1024..65535")

    proto = args.proto.resolve()
    snapshot = dag(proto, request(proto), args.rpc_port)
    if snapshot["networkName"] != "zkas-simnet":
        parser.exit(1, "gRPC listener did not report the expected Simnet network\n")
    print(json.dumps(snapshot, sort_keys=True))


if __name__ == "__main__":
    main()
