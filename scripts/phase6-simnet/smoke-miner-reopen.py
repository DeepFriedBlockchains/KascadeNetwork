#!/usr/bin/env python3
"""Exercise the archived Simnet launcher, bundled miner and persistent restart."""

import argparse
from contextlib import ExitStack
import json
from pathlib import Path
import re
import signal
import struct
import subprocess
import sys
from tempfile import TemporaryDirectory
import time


GENESIS = "f29571536b7aedfa6655a34106c846a5f28510952d27d689b36b14c2099187dc"
# The same zero-payload transparent Simnet address used by the native relay fixture.
PAYOUT = "zkassim:qqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqrdtwestq"
FRAME = struct.Struct(">BI")
RPC_PORT = 19130


def request(proto):
    return subprocess.run(
        ["protoc", "-I", str(proto), "--encode=protowire.KaspadRequest", str(proto / "messages.proto")],
        input=b"id: 1 getBlockDagInfoRequest {}", capture_output=True, check=True, timeout=5,
    ).stdout


def dag(proto, body):
    frame = subprocess.run(
        [
            "curl", "--noproxy", "*", "--http2-prior-knowledge", "--fail", "--silent", "--show-error",
            "--max-time", "2", "-H", "Content-Type: application/grpc", "-H", "TE: trailers",
            "--data-binary", "@-", f"http://127.0.0.1:{RPC_PORT}/protowire.RPC/MessageStream",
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


def wait_for(label, query, recoverable=()):
    deadline = time.monotonic() + 30
    while time.monotonic() < deadline:
        try:
            result = query()
        except recoverable:
            result = None
        if result is not None:
            return result
        time.sleep(0.1)
    raise RuntimeError(f"timed out waiting for {label}")


def terminate(process):
    if process.poll() is None:
        process.kill()
        process.wait(timeout=5)


def launch(stack, cmd, log):
    stream = stack.enter_context(log.open("wb"))
    process = subprocess.Popen(cmd, stdout=stream, stderr=subprocess.STDOUT)
    stack.callback(terminate, process)
    return process


def stop(process):
    process.send_signal(signal.SIGINT)
    if process.wait(timeout=30) != 0:
        raise RuntimeError("packaged daemon did not shut down cleanly")


def run(package, proto, evidence):
    evidence.mkdir(parents=True, exist_ok=True)
    launch_cmd = [sys.executable, str(package / "lab.py")]
    rpc = ["--rpc-port", str(RPC_PORT)]
    body = request(proto)

    with TemporaryDirectory() as data, ExitStack() as stack:
        node_cmd = launch_cmd + ["start", "--data", data, "--p2p", "127.0.0.1:19131", *rpc]
        node = launch(stack, node_cmd + ["--bootstrap-mining"], evidence / "packaged-node-mine.log")
        before = wait_for("daemon gRPC", lambda: dag(proto, body), (subprocess.SubprocessError,))
        if before != {"networkName": "zkas-simnet", "sink": GENESIS, "pruningPointHash": GENESIS, "virtualDaaScore": 0}:
            raise RuntimeError(f"unexpected initial DAG: {before}")

        miner_log = evidence / "packaged-miner.log"
        miner = launch(stack, launch_cmd + ["mine", *rpc, "--mining-address", PAYOUT], miner_log)

        def accepted():
            if miner.poll() is not None:
                raise RuntimeError("bundled miner exited before an accepted native submission")
            first_result = re.search(r"BLOCK ACCEPTED\s+nonce=(\d+)\s+hash=([a-f0-9]{64})", miner_log.read_text())
            return first_result.groups() if first_result else None

        nonce, mined_hash = wait_for("bundled miner accepted native block", accepted)
        terminate(miner)

        last = None
        consecutive = 0

        def settled():
            nonlocal last, consecutive
            info = dag(proto, body)
            consecutive = consecutive + 1 if info == last else 1
            last = info
            return info if info["virtualDaaScore"] > 0 and consecutive >= 3 else None

        mined = wait_for("stable native tip after stopping miner", settled)
        if mined["sink"] == GENESIS or mined["pruningPointHash"] != GENESIS:
            raise RuntimeError(f"invalid final native DAG: {mined}")
        stop(node)

        reopened_node = launch(stack, node_cmd, evidence / "packaged-node-reopen.log")
        reopened = wait_for("reopened daemon gRPC", lambda: dag(proto, body), (subprocess.SubprocessError,))
        if reopened != mined:
            raise RuntimeError(f"reopened DAG differs from cleanly stopped DAG: {reopened} != {mined}")
        stop(reopened_node)

    report = {
        "scope": "single-host loopback; archived binaries",
        "genesis": before,
        "first_native_acceptance": {"nonce": int(nonce), "hash": mined_hash},
        "before_clean_stop": mined,
        "after_reopen": reopened,
    }
    (evidence / "packaged-miner-reopen.json").write_text(json.dumps(report, indent=2) + "\n")
    print(json.dumps(report))


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("package", type=Path)
    parser.add_argument("proto", type=Path)
    parser.add_argument("evidence", type=Path)
    args = parser.parse_args()
    run(args.package.resolve(), args.proto.resolve(), args.evidence.resolve())
