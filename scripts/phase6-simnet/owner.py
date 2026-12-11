#!/usr/bin/env python3
"""Owner console for the private KASCADE Simnet MVP package (Windows and Linux).

TEST ONLY. Isolated loopback Simnet, inherited economics, disposable plain-text keys.

  keys      make disposable test keys A and B (never overwrites) and print their addresses
  run       start the seed (and by default two followers), mine to key A, show status;
            Ctrl+C stops everything cleanly. Run it again to restart from the same data.
  status    one status line per running node
  balance   balances of keys A and B
  send      pay B from A (or A from B) through a non-mining node and wait for settlement
  wallet    open the desktop wallet (if bundled) pointed at the seed node
  stop      hard-stop processes left by a closed `run` window (nodes resync on next start)

Everything binds to 127.0.0.1. Node data and keys live under ./owner-data next to this file.
"""

import argparse
import json
import os
from pathlib import Path
import signal
import socket
import subprocess
import sys
import time

ROOT = Path(__file__).resolve().parent
WINDOWS = os.name == "nt"
EXE = ".exe" if WINDOWS else ""
SPAWN = {"creationflags": subprocess.CREATE_NEW_PROCESS_GROUP} if WINDOWS else {"start_new_session": True}
DATA = ROOT / "owner-data"
KEYS = DATA / "keys"
STATE = DATA / "running.json"
WALLET = ROOT / "bin" / f"kcade-simnet-testwallet{EXE}"
PROFILE = ROOT / "native-pow.json"
# The desktop wallet reads JSON wRPC on 18850 by default (KASCADE_SIMNET_WRPC_PORT overrides it).
NODES = {
    "seed": {"rpc": 19110, "p2p": "127.0.0.1:19111", "json": 18850},
    "node-b": {"rpc": 19210, "p2p": "127.0.0.1:19211", "json": 19212, "peer": "seed"},
    "node-c": {"rpc": 19310, "p2p": "127.0.0.1:19311", "json": 19312, "peer": "seed"},
}
STATUS_EVERY = 30


def say(message):
    print(f"[{time.strftime('%H:%M:%S')}] {message}", flush=True)


def coinbase_maturity():
    try:
        return int(json.loads((ROOT / "EFFECTIVE-PROFILE.json").read_text())["coinbase_maturity_daa"])
    except (OSError, ValueError, KeyError, TypeError):
        return None


def wallet(*args, timeout=180):
    """Run the test wallet; return (exit code, parsed JSON from stdout or the last stderr line)."""
    result = subprocess.run([str(WALLET), *args], capture_output=True, text=True, timeout=timeout)
    text = result.stdout if result.returncode == 0 else (result.stderr.strip().splitlines() or ["{}"])[-1]
    try:
        return result.returncode, json.loads(text)
    except ValueError:
        return result.returncode, {"output": (result.stdout + result.stderr).strip()[-2000:]}


def info(name):
    code, body = wallet("info", "--rpc", f"127.0.0.1:{NODES[name]['rpc']}", timeout=30)
    return body if code == 0 else None


def listening(endpoint):
    host, port = endpoint.rsplit(":", 1)
    try:
        with socket.create_connection((host, int(port)), timeout=1):
            return True
    except OSError:
        return False


def address_of(key):
    path = KEYS / f"key-{key}.json"
    if not path.exists():
        sys.exit(f"missing {path}; run the 'keys' command first")
    code, body = wallet("address", "--key", str(path))
    if code != 0:
        sys.exit(f"cannot read {path}: {body}")
    return body["address"]


def cmd_keys(_args):
    KEYS.mkdir(parents=True, exist_ok=True)
    for key in ("a", "b"):
        path = KEYS / f"key-{key}.json"
        if not path.exists():
            code, body = wallet("keygen", "--out", str(path))
            if code != 0:
                sys.exit(f"keygen failed: {body}")
        print(f"key {key.upper()}: {address_of(key)}   ({path})")
    print("These keys are DISPOSABLE and stored in plain text. Never send real funds to them.")


def save_state(processes):
    STATE.write_text(json.dumps({name: p.pid for name, p in processes.items()}, indent=2))


def stop_process(name, process, hard=False):
    if process.poll() is not None:
        return process.returncode
    if hard or name == "miner":
        if WINDOWS:
            subprocess.run(["taskkill", "/F", "/T", "/PID", str(process.pid)], capture_output=True)
        else:
            os.killpg(process.pid, signal.SIGKILL)
    else:
        process.send_signal(signal.CTRL_BREAK_EVENT if WINDOWS else signal.SIGINT)
    try:
        return process.wait(timeout=60)
    except subprocess.TimeoutExpired:
        say(f"{name} did not stop within 60 s; killing it")
        stop_process(name, process, hard=True)
        return process.wait()


def start_node(name, logs):
    node = NODES[name]
    command = [sys.executable, str(ROOT / "lab.py"), "start", "--data", str(DATA / name), "--rpc-port", str(node["rpc"]),
               "--p2p", node["p2p"], "--utxoindex", "--json-rpc-port", str(node["json"])]
    peer = node.get("peer")
    if peer:
        deadline = time.time() + 60
        while not listening(NODES[peer]["p2p"]):
            if time.time() > deadline:
                raise RuntimeError(f"{peer} P2P listener did not come up")
            time.sleep(0.5)
        command += ["--peer", NODES[peer]["p2p"]]
    else:
        # Peerless loopback seed: allow mining from a stale tip (first run, or after a long pause).
        command.append("--bootstrap-mining")
    log = (logs / f"{name}.log").open("a")
    process = subprocess.Popen(command, stdout=log, stderr=subprocess.STDOUT, cwd=ROOT, **SPAWN)
    deadline = time.time() + 90
    while time.time() < deadline:
        if process.poll() is not None:
            raise RuntimeError(f"{name} exited during startup (code {process.returncode}); see {logs / (name + '.log')}")
        if info(name):
            return process
        time.sleep(0.5)
    stop_process(name, process, hard=True)
    raise RuntimeError(f"{name} RPC did not become ready within 90 s; see {logs / (name + '.log')}")


def status_line(name, previous):
    current = info(name)
    if not current:
        return f"{name}: RPC unavailable", previous
    rate = ""
    if previous:
        elapsed = time.time() - previous[0]
        if elapsed > 0:
            rate = f" {(current['virtual_daa_score'] - previous[1]['virtual_daa_score']) / elapsed:.2f} DAA/s"
    line = (f"{name}: daa {current['virtual_daa_score']} blocks {current['block_count']}{rate} "
            f"difficulty {current['difficulty']:.0f} peers {len(current['peers'])} sink {current['sink'][:12]}")
    return line, (time.time(), current)


def busy_ports(names):
    busy = []
    for name in names:
        node = NODES[name]
        for endpoint in (f"127.0.0.1:{node['rpc']}", node["p2p"], f"127.0.0.1:{node['json']}"):
            if listening(endpoint):
                busy.append(endpoint)
    return busy


def _interrupt(*_):
    raise KeyboardInterrupt


def cmd_run(args):
    if WINDOWS:
        # Ctrl+Break (and a CTRL_BREAK_EVENT from a supervising script) stops cleanly like Ctrl+C.
        signal.signal(signal.SIGBREAK, _interrupt)
    names = ["seed", "node-b", "node-c"][: args.nodes]
    busy = busy_ports(names)
    if busy:
        sys.exit(f"ports already in use: {', '.join(busy)}. Is another run window open? Use 'stop' if it was closed.")
    if not args.no_mine:
        mining_address = address_of("a")
    logs = DATA / "logs"
    logs.mkdir(parents=True, exist_ok=True)
    processes = {}
    try:
        for name in names:
            say(f"starting {name} (logs: {logs / (name + '.log')})")
            processes[name] = start_node(name, logs)
            save_state(processes)
        if not args.no_mine:
            say(f"starting the miner (1 thread) paying key A {mining_address}")
            log = (logs / "miner.log").open("a")
            processes["miner"] = subprocess.Popen(
                [sys.executable, str(ROOT / "lab.py"), "mine", "--rpc-port", str(NODES["seed"]["rpc"]),
                 "--mining-address", mining_address], stdout=log, stderr=subprocess.STDOUT, cwd=ROOT, **SPAWN)
            save_state(processes)
        say(f"running. Desktop wallet: JSON wRPC 127.0.0.1:{NODES['seed']['json']}. Press Ctrl+C to stop everything cleanly.")
        if not (DATA / "seed" / ".warm").exists():
            say("first run: difficulty starts at the minimum, so blocks come much faster than 5 per second until it adapts "
                "(about 20 to 40 minutes on one CPU thread). Everything works meanwhile.")
        history = {}
        while True:
            for name, process in list(processes.items()):
                if process.poll() is not None:
                    raise RuntimeError(f"{name} stopped unexpectedly (code {process.returncode}); see {logs / (name + '.log')}")
            for name in names:
                line, history[name] = status_line(name, history.get(name))
                say(line)
            seed = history.get("seed")
            if seed and seed[1] and seed[1]["difficulty"] > 1000:
                (DATA / "seed" / ".warm").touch()
            time.sleep(STATUS_EVERY)
    except KeyboardInterrupt:
        say("Ctrl+C: stopping cleanly")
    except RuntimeError as error:
        say(f"error: {error}; stopping the rest")
    finally:
        for name in ["miner", *reversed(names)]:
            if name in processes:
                code = stop_process(name, processes.pop(name))
                say(f"{name} stopped (code {code})")
        if STATE.exists():
            STATE.unlink()
        say("all stopped. Run again to restart from the same data.")


def cmd_stop(_args):
    if not STATE.exists():
        print("nothing recorded as running")
        return
    for name, pid in json.loads(STATE.read_text()).items():
        if WINDOWS:
            result = subprocess.run(["taskkill", "/F", "/T", "/PID", str(pid)], capture_output=True, text=True)
            print(f"{name} (pid {pid}): {'stopped' if result.returncode == 0 else 'not running'}")
        else:
            try:
                os.killpg(pid, signal.SIGKILL)
                print(f"{name} (pid {pid}): stopped")
            except ProcessLookupError:
                print(f"{name} (pid {pid}): not running")
    STATE.unlink()
    print("hard stop: the nodes check and resync their databases on the next run")


def cmd_status(_args):
    for name in NODES:
        line, _ = status_line(name, None)
        print(line)


def cmd_balance(_args):
    for key in ("a", "b"):
        address = address_of(key)
        code, body = wallet("balance", "--rpc", f"127.0.0.1:{NODES['seed']['rpc']}", "--address", address,
                            "--profile", str(PROFILE))
        print(f"key {key.upper()}: {json.dumps(body)}")


def cmd_send(args):
    payer, payee = ("a", "b") if args.direction == "a-to-b" else ("b", "a")
    # Submit through a non-mining node when one is running, like the acceptance run.
    via = next((n for n in ("node-c", "node-b", "seed") if info(n)), None)
    if not via:
        sys.exit("no node is running; start one with the 'run' command first")
    to = args.to or address_of(payee)
    code, sent = wallet("send", "--rpc", f"127.0.0.1:{NODES[via]['rpc']}", "--key", str(KEYS / f"key-{payer}.json"),
                        "--to", to, "--amount", args.amount, "--profile", str(PROFILE))
    print(json.dumps(sent, indent=2))
    if code != 0:
        sys.exit(code)
    watcher = "seed" if via != "seed" else via
    code, settled = wallet("wait", "--rpc", f"127.0.0.1:{NODES[watcher]['rpc']}", "--txid", sent["txid"], "--address", to,
                           "--confirmations", "10", "--timeout-secs", "300", timeout=360)
    print(json.dumps(settled, indent=2))
    sys.exit(code)


def cmd_wallet(_args):
    candidates = sorted((ROOT / "desktop-wallet").glob(f"*{EXE or ''}")) if (ROOT / "desktop-wallet").is_dir() else []
    candidates = [c for c in candidates if c.is_file() and (WINDOWS and c.suffix == ".exe" or not WINDOWS and os.access(c, os.X_OK))]
    if not candidates:
        sys.exit("no desktop wallet is bundled in desktop-wallet/; see README.md, section 'Desktop wallet'")
    environment = dict(os.environ)
    environment["KASCADE_SIMNET_WRPC_PORT"] = str(NODES["seed"]["json"])
    maturity = coinbase_maturity()
    if maturity:
        environment["KASCADE_SIMNET_COINBASE_MATURITY"] = str(maturity)
    say(f"opening {candidates[0].name} (JSON wRPC 127.0.0.1:{NODES['seed']['json']}, coinbase maturity {maturity})")
    subprocess.Popen([str(candidates[0])], env=environment, cwd=candidates[0].parent, **SPAWN)


def main():
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    sub = parser.add_subparsers(dest="command", required=True)
    sub.add_parser("keys")
    run = sub.add_parser("run")
    run.add_argument("--nodes", type=int, choices=(1, 2, 3), default=3)
    run.add_argument("--no-mine", action="store_true")
    sub.add_parser("status")
    sub.add_parser("balance")
    send = sub.add_parser("send")
    send.add_argument("--amount", default="10")
    send.add_argument("--direction", choices=("a-to-b", "b-to-a"), default="a-to-b")
    send.add_argument("--to", help="any kcadesim: address instead of the other test key")
    sub.add_parser("wallet")
    sub.add_parser("stop")
    args = parser.parse_args()
    if not WALLET.exists():
        sys.exit(f"missing {WALLET}; run this from the extracted package folder")
    DATA.mkdir(exist_ok=True)
    {"keys": cmd_keys, "run": cmd_run, "status": cmd_status, "balance": cmd_balance, "send": cmd_send,
     "wallet": cmd_wallet, "stop": cmd_stop}[args.command](args)


if __name__ == "__main__":
    main()
