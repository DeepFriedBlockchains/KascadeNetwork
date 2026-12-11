#!/usr/bin/env python3
"""Sustained block-rate qualification for the private Simnet MVP package. TEST ONLY.

A 120-second window after warm-up (acceptance step 06) shows that mining is near 5 BPS at
that moment. It does not show that difficulty has settled: the sampled DAA window spans
13,220 DAA score (about 44 minutes at 5 BPS), so the rate keeps drifting for a long time.
This driver starts the three-node owner network (owner.py run), waits for the same warm-up
gate as the acceptance run, then measures for --minutes in 10-minute windows and reports
blocks/s, DAA/s and difficulty per window.

Pass criteria (all must hold; fail closed):
  * overall blocks/s over the whole measurement in [4.5, 5.5]
  * every 10-minute window in [4.0, 6.0] blocks/s
  * DAA score delta / block delta in [0.95, 1.05] (no large red/merge-depth gap)
  * all three nodes agree on the DAA score within 50 at every sample

Usage: python3 sustained_rate.py PACKAGE_DIR EVIDENCE_DIR [--minutes 120] [--warmup-timeout 5400]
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
RPC = {"seed": 19110, "node-b": 19210, "node-c": 19310}
WINDOW = 600


def info(package, name):
    result = subprocess.run([str(package / "bin" / f"kcade-simnet-testwallet{EXE}"), "info", "--rpc",
                             f"127.0.0.1:{RPC[name]}"], capture_output=True, text=True, timeout=60)
    return json.loads(result.stdout) if result.returncode == 0 else None


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("package", type=Path)
    parser.add_argument("evidence", type=Path)
    parser.add_argument("--minutes", type=int, default=120)
    parser.add_argument("--warmup-timeout", type=int, default=5400)
    args = parser.parse_args()
    package, evidence = args.package.resolve(), args.evidence.resolve()
    evidence.mkdir(parents=True, exist_ok=True)
    samples_path = evidence / "sustained-samples.jsonl"
    started = time.time()

    def log(message):
        print(f"[{time.time() - started:8.1f}s] {message}", flush=True)

    if subprocess.run([sys.executable, str(package / "owner.py"), "keys"], cwd=package).returncode != 0:
        sys.exit("keys failed")
    run_log = (evidence / "owner-run.log").open("a")
    run = subprocess.Popen([sys.executable, str(package / "owner.py"), "run"], cwd=package, stdout=run_log,
                           stderr=subprocess.STDOUT, **SPAWN)
    result = {"passed": False}
    try:
        deadline = time.time() + 180
        while not all(info(package, n) for n in RPC):
            if run.poll() is not None or time.time() > deadline:
                sys.exit("network did not start; see owner-run.log")
            time.sleep(5)

        # Warm-up gate (same as acceptance): three consecutive 60 s windows in 4.0..6.5 DAA/s,
        # difficulty not falling by more than 1.5 % across them.
        streak, previous = [], info(package, "seed")
        deadline = time.time() + args.warmup_timeout
        while len(streak) < 3:
            if time.time() > deadline:
                sys.exit("warm-up did not settle in time")
            time.sleep(60)
            current = info(package, "seed")
            rate = (current["virtual_daa_score"] - previous["virtual_daa_score"]) / 60
            log(f"warm-up: {rate:.3f} DAA/s, difficulty {current['difficulty']:.0f}")
            streak = streak + [(rate, current["difficulty"])] if 4.0 <= rate <= 6.5 else []
            if len(streak) == 3 and streak[-1][1] < streak[0][1] * 0.985:
                streak = streak[1:]
            previous = current
        log("warm-up gate passed; measuring")

        first = {n: info(package, n) for n in RPC}
        t0 = time.time()
        windows, window_start, disagreements = [], (t0, first["seed"]), 0
        end = t0 + args.minutes * 60
        while time.time() < end:
            time.sleep(60)
            now = time.time()
            sample = {n: info(package, n) for n in RPC}
            if any(v is None for v in sample.values()):
                sys.exit(f"a node stopped answering: {[n for n, v in sample.items() if v is None]}")
            scores = [v["virtual_daa_score"] for v in sample.values()]
            agree = max(scores) - min(scores) <= 50
            disagreements += 0 if agree else 1
            with samples_path.open("a") as handle:
                handle.write(json.dumps({"t": round(now - t0, 1), "agree": agree, **{
                    n: {k: v[k] for k in ("virtual_daa_score", "block_count", "difficulty", "sink")} for n, v in sample.items()}}) + "\n")
            if now - window_start[0] >= WINDOW:
                seconds = now - window_start[0]
                seed = sample["seed"]
                window = {
                    "end_minute": round((now - t0) / 60, 1),
                    "blocks_per_s": round((seed["block_count"] - window_start[1]["block_count"]) / seconds, 3),
                    "daa_per_s": round((seed["virtual_daa_score"] - window_start[1]["virtual_daa_score"]) / seconds, 3),
                    "difficulty": round(seed["difficulty"]),
                }
                windows.append(window)
                log(f"window: {json.dumps(window)}")
                window_start = (now, seed)
        last = info(package, "seed")
        seconds = time.time() - t0
        blocks = last["block_count"] - first["seed"]["block_count"]
        daa = last["virtual_daa_score"] - first["seed"]["virtual_daa_score"]
        result = {
            "minutes": round(seconds / 60, 1),
            "blocks_per_s": round(blocks / seconds, 3),
            "daa_per_s": round(daa / seconds, 3),
            "daa_to_block_ratio": round(daa / blocks, 4) if blocks else None,
            "difficulty_start": round(first["seed"]["difficulty"]),
            "difficulty_end": round(last["difficulty"]),
            "windows": windows,
            "node_disagreement_samples": disagreements,
        }
        checks = {
            "overall_4.5_to_5.5": 4.5 <= result["blocks_per_s"] <= 5.5,
            "every_window_4.0_to_6.0": bool(windows) and all(4.0 <= w["blocks_per_s"] <= 6.0 for w in windows),
            "daa_block_ratio_0.95_to_1.05": result["daa_to_block_ratio"] is not None and 0.95 <= result["daa_to_block_ratio"] <= 1.05,
            "nodes_agree": disagreements == 0,
        }
        result["checks"] = checks
        result["passed"] = all(checks.values())
    finally:
        run.send_signal(signal.CTRL_BREAK_EVENT if WINDOWS else signal.SIGINT)
        try:
            run.wait(timeout=240)
        except subprocess.TimeoutExpired:
            run.kill()
        (evidence / "sustained-summary.json").write_text(json.dumps(result, indent=2) + "\n")
        print(json.dumps(result, indent=2), flush=True)
    sys.exit(0 if result.get("passed") else 1)


if __name__ == "__main__":
    main()
