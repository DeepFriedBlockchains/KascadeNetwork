#!/usr/bin/env python3
"""Measure cold-start difficulty convergence and hashrate surges on one packaged Simnet node.

TEST ONLY. Starts a fresh peerless loopback seed from an extracted MVP package, mines with the
bundled miner at a schedule of thread counts, and records the accepted DAA rate and difficulty for
every 60-second window. Writes JSON lines plus a summary with time-to-convergence per phase.

Usage: python3 calibrate_difficulty.py PACKAGE_DIR OUT_DIR --schedule 1:40,3:25,1:25
       (each item is THREADS:MINUTES; phases run in order without restarting the node)
"""

import argparse
import json
import os
from pathlib import Path
import signal
import subprocess
import sys
import time

WINDOWS = os.name == "nt"
EXE = ".exe" if WINDOWS else ""
SPAWN = {"creationflags": subprocess.CREATE_NEW_PROCESS_GROUP} if WINDOWS else {"start_new_session": True}
BAND = (4.0, 6.5)


def main():
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("package", type=Path)
    parser.add_argument("out", type=Path)
    parser.add_argument("--schedule", default="1:40,3:25,1:25")
    parser.add_argument("--rpc-port", type=int, default=19810)
    args = parser.parse_args()
    package, out = args.package.resolve(), args.out.resolve()
    out.mkdir(parents=True, exist_ok=False)
    schedule = [tuple(int(v) for v in item.split(":")) for item in args.schedule.split(",")]
    wallet = package / f"bin/kcade-simnet-testwallet{EXE}"
    rpc = f"127.0.0.1:{args.rpc_port}"

    def info():
        return json.loads(subprocess.check_output([str(wallet), "info", "--rpc", rpc], text=True, timeout=60))

    address = json.loads(subprocess.check_output([str(wallet), "keygen", "--out", str(out / "key.json")], text=True))["address"]
    node = subprocess.Popen(
        [sys.executable, str(package / "lab.py"), "start", "--data", str(out / "data"), "--rpc-port", str(args.rpc_port),
         "--p2p", f"127.0.0.1:{args.rpc_port + 1}", "--bootstrap-mining"],
        stdout=(out / "node.log").open("w"), stderr=subprocess.STDOUT, cwd=package, **SPAWN)
    miner = None

    def stop(process, hard):
        if hard and WINDOWS:
            subprocess.run(["taskkill", "/F", "/T", "/PID", str(process.pid)], capture_output=True)
        elif hard:
            os.killpg(process.pid, signal.SIGKILL)
        else:
            process.send_signal(signal.CTRL_BREAK_EVENT if WINDOWS else signal.SIGINT)
        process.wait(timeout=60)

    try:
        for _ in range(120):
            try:
                genesis = info()
                break
            except subprocess.CalledProcessError:
                time.sleep(0.5)
        else:
            raise SystemExit("node RPC not ready")
        started = time.time()
        phases = []
        for index, (threads, minutes) in enumerate(schedule):
            if miner:
                stop(miner, hard=True)
            miner = subprocess.Popen(
                [sys.executable, str(package / "lab.py"), "mine", "--rpc-port", str(args.rpc_port), "--mining-address", address,
                 "--miner-threads", str(threads)],
                stdout=(out / f"miner-{index}.log").open("w"), stderr=subprocess.STDOUT, cwd=package, **SPAWN)
            phase = {"phase": index, "threads": threads, "minutes": minutes, "windows": []}
            previous = info()
            in_band, converged_after = 0, None
            for minute in range(minutes):
                t0 = time.time()
                time.sleep(60)
                current = info()
                elapsed = time.time() - t0
                rate = (current["virtual_daa_score"] - previous["virtual_daa_score"]) / elapsed
                settling = current["difficulty"] >= previous["difficulty"] * 0.985
                in_band = in_band + 1 if BAND[0] <= rate <= BAND[1] and settling else 0
                if in_band >= 3 and converged_after is None:
                    converged_after = minute + 1
                window = {"phase": index, "threads": threads, "minute": minute + 1, "t": round(time.time() - started, 1),
                          "daa_per_second": round(rate, 3), "difficulty": round(current["difficulty"], 1),
                          "virtual_daa_score": current["virtual_daa_score"]}
                phase["windows"].append(window)
                with (out / "windows.jsonl").open("a") as handle:
                    handle.write(json.dumps(window) + "\n")
                print(json.dumps(window), flush=True)
                previous = current
            rates = [w["daa_per_second"] for w in phase["windows"]]
            tail = rates[-5:]
            phase.update({
                "converged_after_minutes": converged_after,
                "max_rate": max(rates), "min_rate": min(rates),
                "last5_mean_rate": round(sum(tail) / len(tail), 3),
                "final_difficulty": phase["windows"][-1]["difficulty"],
            })
            phases.append(phase)
        summary = {
            "genesis_hash": genesis["sink"] if genesis["virtual_daa_score"] == 0 else None,
            "network_id": genesis["network_id"],
            "schedule": args.schedule,
            "phases": [{k: v for k, v in p.items() if k != "windows"} for p in phases],
        }
        (out / "summary.json").write_text(json.dumps(summary, indent=2))
        print(json.dumps(summary, indent=2))
    finally:
        if miner and miner.poll() is None:
            stop(miner, hard=True)
        if node.poll() is None:
            stop(node, hard=False)


if __name__ == "__main__":
    main()
