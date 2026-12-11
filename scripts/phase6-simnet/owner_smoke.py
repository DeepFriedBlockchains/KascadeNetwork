#!/usr/bin/env python3
"""Smoke test of the owner console (owner.py) inside an extracted MVP package. TEST ONLY.

Runs: keys -> run (3 nodes + miner) -> status -> wait for maturity -> send A->B with settlement
-> balance -> clean stop with Ctrl+Break/SIGINT -> run again (restart from the same data) -> stop.
Fresh data starts at minimum difficulty, so blocks are fast and coinbase matures quickly.
Exit code 0 means every check passed. Not packaged; used by CI.

Usage: python3 owner_smoke.py PACKAGE_DIR
"""

import json
import os
from pathlib import Path
import signal
import subprocess
import sys
import time

WINDOWS = os.name == "nt"
SPAWN = {"creationflags": subprocess.CREATE_NEW_PROCESS_GROUP} if WINDOWS else {"start_new_session": True}


def owner(package, *args, timeout=600):
    result = subprocess.run([sys.executable, str(package / "owner.py"), *args], cwd=package, capture_output=True,
                            text=True, timeout=timeout)
    print(f"$ owner.py {' '.join(args)} -> {result.returncode}\n{result.stdout}{result.stderr}", flush=True)
    return result


def start_run(package, log):
    return subprocess.Popen([sys.executable, str(package / "owner.py"), "run"], cwd=package, stdout=log,
                            stderr=subprocess.STDOUT, **SPAWN)


def wait_all_status(package, deadline_s=240):
    deadline = time.time() + deadline_s
    while time.time() < deadline:
        lines = owner(package, "status", timeout=120).stdout.strip().splitlines()
        if len(lines) == 3 and all("RPC unavailable" not in line for line in lines):
            return lines
        time.sleep(5)
    raise SystemExit("FAIL: three nodes did not all answer status")


def clean_stop(process, log_path):
    process.send_signal(signal.CTRL_BREAK_EVENT if WINDOWS else signal.SIGINT)
    code = process.wait(timeout=240)
    text = log_path.read_text(errors="replace")
    for name in ("miner", "node-c", "node-b", "seed"):
        if f"{name} stopped" not in text:
            raise SystemExit(f"FAIL: {name} was not reported stopped; log tail:\n{text[-3000:]}")
    if "all stopped" not in text:
        raise SystemExit("FAIL: run did not finish its shutdown")
    return code


def main():
    package = Path(sys.argv[1]).resolve()
    if owner(package, "keys").returncode != 0:
        raise SystemExit("FAIL: keys")
    log_path = package / "owner-smoke-run.log"
    with log_path.open("a") as log:
        run = start_run(package, log)
        try:
            wait_all_status(package)
            # Coinbase maturity is 500 DAA; at minimum difficulty this takes seconds to a few minutes.
            deadline = time.time() + 600
            while True:
                sent = owner(package, "send", "--amount", "7", timeout=420)
                if sent.returncode == 0:
                    break
                if time.time() > deadline or "insufficient_mature_funds" not in sent.stdout + sent.stderr:
                    raise SystemExit("FAIL: send A->B did not settle")
                time.sleep(15)
            balance = owner(package, "balance")
            if balance.returncode != 0 or "key B" not in balance.stdout:
                raise SystemExit("FAIL: balance")
            code = clean_stop(run, log_path)
            print(f"run exited {code} after a clean stop", flush=True)
            # Restart from the same data and check that the nodes come back and agree.
            run = start_run(package, log)
            lines = wait_all_status(package)
            print("restarted:", *lines, sep="\n  ", flush=True)
            if owner(package, "stop").returncode != 0:
                raise SystemExit("FAIL: hard stop command")
            run.wait(timeout=240)
            print(json.dumps({"owner_console_smoke": "passed"}), flush=True)
        finally:
            if run.poll() is None:
                run.kill()


if __name__ == "__main__":
    main()
