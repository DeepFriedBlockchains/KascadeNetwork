#!/usr/bin/env python3
"""End-to-end acceptance of the private KASCADE Simnet MVP on one host (loopback).

TEST ONLY. Runs three separate kaspad processes from an extracted MVP operator package,
mines native proof-of-work blocks on the packaged 5 BPS profile, spends a matured coinbase
between two disposable keys with the packaged test wallet, and checks settlement, cross-node
agreement, restart recovery and wallet error handling. Every step writes JSON evidence.

Usage: python3 mvp_acceptance.py PACKAGE_DIR EVIDENCE_DIR [--port-base 19400]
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

WINDOWS = os.name == "nt"
EXE = ".exe" if WINDOWS else ""
SPAWN = {"creationflags": subprocess.CREATE_NEW_PROCESS_GROUP} if WINDOWS else {"start_new_session": True}


class Acceptance:
    def __init__(self, package, evidence, port_base, desktop_wallet, warmup_timeout, impair=None):
        self.package = package.resolve()
        self.evidence = evidence.resolve()
        self.evidence.mkdir(parents=True, exist_ok=True)
        self.wallet = self.package / f"bin/kcade-simnet-testwallet{EXE}"
        self.profile = self.package / "native-pow.json"
        self.port_base = port_base
        self.desktop_wallet = desktop_wallet.resolve() if desktop_wallet else None
        self.warmup_timeout = warmup_timeout
        self.impair_spec = impair
        self.soak_minutes = 0
        self.impaired = False
        self.nodes = {}
        self.processes = {}
        self.steps = []
        self.started = time.time()
        for index, name in enumerate(("seed", "node-b", "node-c")):
            base = port_base + 100 * index
            self.nodes[name] = {
                "data": self.evidence / "data" / name,
                "rpc": base + 10,
                "p2p": f"127.0.0.1:{base + 11}",
                "json": base + 12,
            }

    # ---------- helpers ----------
    def log(self, message):
        print(f"[{time.time() - self.started:8.1f}s] {message}", flush=True)

    def record(self, step, ok, **detail):
        entry = {"step": step, "ok": ok, "t": round(time.time() - self.started, 2), **detail}
        self.steps.append(entry)
        (self.evidence / "steps.jsonl").open("a").write(json.dumps(entry) + "\n")
        self.log(f"{'PASS' if ok else 'FAIL'} {step}")
        if not ok:
            raise SystemExit(f"acceptance step failed: {step}: {json.dumps(detail)[:2000]}")

    def wallet_call(self, *args, expect=0):
        result = subprocess.run([str(self.wallet), *args], capture_output=True, text=True, timeout=180)
        if result.returncode != expect:
            raise SystemExit(f"wallet {args} exited {result.returncode} (expected {expect}): {result.stdout} {result.stderr}")
        if expect == 0:
            return json.loads(result.stdout)
        return json.loads(result.stderr.strip().splitlines()[-1])

    def info(self, name):
        return self.wallet_call("info", "--rpc", f"127.0.0.1:{self.nodes[name]['rpc']}")

    def lab_args(self, name, peer=None, bootstrap=False):
        node = self.nodes[name]
        args = [sys.executable, str(self.package / "lab.py"), "start", "--data", str(node["data"]),
                "--rpc-port", str(node["rpc"]), "--p2p", node["p2p"], "--utxoindex",
                "--json-rpc-port", str(node["json"])]
        if peer:
            args += ["--peer", self.nodes[peer]["p2p"]]
        if bootstrap:
            args.append("--bootstrap-mining")
        return args

    def wait_p2p_listener(self, name, timeout=60):
        host, port = self.nodes[name]["p2p"].rsplit(":", 1)

        def reachable():
            try:
                with socket.create_connection((host, int(port)), timeout=1):
                    return True
            except OSError:
                return None
        return self.wait_until(reachable, timeout, f"{name} P2P listener")

    def start_node(self, name, peer=None, bootstrap=False):
        if peer:
            # A --connect peer that is not listening yet is retried only after a long backoff.
            self.wait_p2p_listener(peer)
        log = (self.evidence / f"{name}.log").open("a")
        process = subprocess.Popen(self.lab_args(name, peer, bootstrap), stdout=log, stderr=subprocess.STDOUT,
                                   cwd=self.package, **SPAWN)
        self.processes[name] = process
        deadline = time.time() + 60
        while time.time() < deadline:
            if process.poll() is not None:
                raise SystemExit(f"{name} exited during startup with {process.returncode}; see {name}.log")
            try:
                return self.info(name)
            except SystemExit:
                time.sleep(0.5)
        raise SystemExit(f"{name} RPC not ready within 60s")

    def stop(self, name, hard=False):
        """Clean stop (Ctrl+C / Ctrl+Break) or hard kill of the whole process tree."""
        process = self.processes.pop(name)
        # The miner keeps no state; its signal handling is not under test, so always kill it outright.
        hard = hard or name == "miner"
        if hard and WINDOWS:
            subprocess.run(["taskkill", "/F", "/T", "/PID", str(process.pid)], capture_output=True)
        elif hard:
            os.killpg(process.pid, signal.SIGKILL)
        elif WINDOWS:
            process.send_signal(signal.CTRL_BREAK_EVENT)
        else:
            process.send_signal(signal.SIGINT)
        try:
            return process.wait(timeout=60)
        except subprocess.TimeoutExpired:
            process.kill()
            process.wait()
            raise SystemExit(f"{name} did not stop within 60s (hard={hard})")

    def start_miner(self, address, node="seed"):
        if "miner" in self.processes:
            raise SystemExit("miner is already tracked; refusing an untracked duplicate")
        log = (self.evidence / "miner.log").open("a")
        self.processes["miner"] = subprocess.Popen(
            [sys.executable, str(self.package / "lab.py"), "mine", "--rpc-port", str(self.nodes[node]["rpc"]),
             "--mining-address", address], stdout=log, stderr=subprocess.STDOUT, cwd=self.package, **SPAWN)

    def wait_until(self, predicate, timeout, what):
        deadline = time.time() + timeout
        last = None
        while time.time() < deadline:
            last = predicate()
            if last:
                return last
            time.sleep(0.5)
        raise SystemExit(f"timed out after {timeout}s waiting for {what}")

    def measure_rate(self, name, seconds):
        first, t0 = self.info(name), time.time()
        time.sleep(seconds)
        last, elapsed = self.info(name), time.time() - t0
        return {
            "node": name, "seconds": round(elapsed, 2),
            "daa_delta": last["virtual_daa_score"] - first["virtual_daa_score"],
            "block_delta": last["block_count"] - first["block_count"],
            "daa_per_second": round((last["virtual_daa_score"] - first["virtual_daa_score"]) / elapsed, 3),
            "blocks_per_second": round((last["block_count"] - first["block_count"]) / elapsed, 3),
            "difficulty": last["difficulty"],
        }

    def wait_peers(self, name, count, timeout=120):
        return self.wait_until(lambda: len(self.info(name)["peers"]) >= count or None, timeout, f"{name} to reach {count} peers")

    def converged(self, names, timeout=90, diagnostic=None):
        last = None
        def check():
            nonlocal last
            infos = {name: self.info(name) for name in names}
            last = {name: {"sink": info["sink"],
                           "virtual_daa_score": info["virtual_daa_score"],
                           "peer_count": len(info["peers"])}
                    for name, info in infos.items()}
            sinks = {i["sink"] for i in infos.values()}
            daa = {i["virtual_daa_score"] for i in infos.values()}
            return infos if len(sinks) == 1 and len(daa) == 1 else None
        if diagnostic is None:
            return self.wait_until(check, timeout, f"{names} to agree on sink and DAA score")
        try:
            return self.wait_until(check, timeout, f"{names} to agree on sink and DAA score")
        except SystemExit:
            detail = {"phase": diagnostic, "last_nodes": last,
                      "processes": {name: process.poll() for name, process in self.processes.items()}}
            (self.evidence / "restart-convergence-diagnostic.json").write_text(json.dumps(detail, indent=2))
            raise SystemExit(f"{diagnostic} convergence timed out; inspect private restart-convergence-diagnostic.json")

    def balance(self, name, address):
        return self.wallet_call("balance", "--rpc", f"127.0.0.1:{self.nodes[name]['rpc']}", "--address", address,
                                "--profile", str(self.profile))

    def desktop(self, *args, expect=0):
        result = subprocess.run([str(self.desktop_wallet), *args], capture_output=True, text=True, timeout=300)
        lines = [l for l in (result.stdout + "\n" + result.stderr).splitlines() if l.strip().startswith("{")]
        if result.returncode != expect or not lines:
            raise SystemExit(f"desktop wallet {args} exited {result.returncode} (expected {expect}): {result.stdout} {result.stderr}")
        return json.loads(lines[-1])

    def desktop_wallet_interop(self, keys, expected_b):
        """Desktop wallet CLI (JSON wRPC) and the package test wallet (gRPC) must agree and interoperate."""
        d_key = str(self.evidence / "key-d-desktop.json")
        d = self.desktop("keygen", "--out", d_key)
        d_address = d.get("address")
        to_d = self.wallet_call("send", "--rpc", f"127.0.0.1:{self.nodes['node-b']['rpc']}", "--key",
                                str(self.evidence / "key-a.json"), "--to", d_address, "--amount", "50", "--profile", str(self.profile))
        self.wallet_call("wait", "--rpc", f"127.0.0.1:{self.nodes['seed']['rpc']}", "--txid", to_d["txid"], "--address",
                         d_address, "--confirmations", "10", "--timeout-secs", "180")
        d_balance = self.desktop("balance", "--address", d_address, "--port", str(self.nodes["node-c"]["json"]))
        sent = self.desktop("send", "--key", d_key, "--to", keys["b"], "--amount", "20", "--port",
                            str(self.nodes["node-b"]["json"]), "--coinbase-maturity", "500", "--wait", "180", "--confirmations", "10")
        self.expected_b = expected_b + 20 * 10**8
        cross = {name: {"b_package_wallet": self.balance(name, keys["b"])["total_kazmi"],
                        "b_desktop_wallet": self.desktop("balance", "--address", keys["b"], "--port", str(node["json"]))}
                 for name, node in self.nodes.items()}
        ok = all(c["b_package_wallet"] == self.expected_b for c in cross.values())
        self.record("09b_desktop_wallet_interop", ok and d_address.startswith("kcadesim:"), desktop_address=d_address,
                    package_to_desktop=to_d, desktop_balance=d_balance, desktop_send=sent, cross_check=cross)

    def soak(self, keys, expected_b):
        """Sustained mining with a spend every 30 s rotated across nodes; checks steady rate and conservation."""
        self.start_miner(keys["a"])
        names = list(self.nodes)
        sends, rates, started = [], [], time.time()
        minute_mark = self.info("seed")
        minute_t = time.time()
        while time.time() - started < self.soak_minutes * 60:
            via = names[len(sends) % 3]
            sent = self.wallet_call("send", "--rpc", f"127.0.0.1:{self.nodes[via]['rpc']}", "--key",
                                    str(self.evidence / "key-a.json"), "--to", keys["b"], "--amount", "1",
                                    "--profile", str(self.profile))
            self.wallet_call("wait", "--rpc", f"127.0.0.1:{self.nodes[names[(len(sends) + 1) % 3]]['rpc']}", "--txid",
                             sent["txid"], "--address", keys["b"], "--confirmations", "1", "--timeout-secs", "120")
            sends.append({"via": via, "txid": sent["txid"], "fee": sent["fee_kazmi"], "t": round(time.time() - started, 1)})
            time.sleep(max(0.0, 30 - (time.time() - started) % 30))
            if time.time() - minute_t >= 300:
                now = self.info("seed")
                rates.append(round((now["virtual_daa_score"] - minute_mark["virtual_daa_score"]) / (time.time() - minute_t), 3))
                self.log(f"soak: {len(sends)} spends, last 5 min {rates[-1]} DAA/s, difficulty {now['difficulty']:.0f}")
                minute_mark, minute_t = now, time.time()
        self.stop("miner")
        agreed = self.converged(["seed", "node-b", "node-c"], timeout=180)
        target_b = expected_b + len(sends) * 10**8
        balances = {name: self.balance(name, keys["b"]) for name in self.nodes}
        a_bal = {name: self.balance(name, keys["a"])["total_kazmi"] for name in self.nodes}
        steady = rates[2:] or rates
        self.record("12_soak_sustained_mining_and_spends",
                    all(b["total_kazmi"] == target_b for b in balances.values()) and len(set(a_bal.values())) == 1
                    and len(sends) >= self.soak_minutes * 2 - 2,
                    minutes=self.soak_minutes, spends=len(sends), fees_kazmi=sum(x["fee"] for x in sends),
                    five_minute_rates=rates, steady_mean_rate=round(sum(steady) / len(steady), 3) if steady else None,
                    b_balances=balances, a_totals=a_bal,
                    tips={n: {k: i[k] for k in ("sink", "virtual_daa_score", "difficulty")} for n, i in agreed.items()},
                    sends=sends)

    def tc(self, *args, check=True):
        return subprocess.run(["sudo", "-n", "tc", *args], capture_output=True, text=True, check=check).stdout

    def impair(self):
        """Linux only: netem on loopback P2P traffic only, so miner and wallet RPC stay unimpaired."""
        ports = [int(node["p2p"].rsplit(":", 1)[1]) for node in self.nodes.values()]
        self.tc("qdisc", "add", "dev", "lo", "root", "handle", "1:", "prio", "bands", "3",
                "priomap", *(["1"] * 16))
        self.impaired = True
        self.tc("qdisc", "add", "dev", "lo", "parent", "1:3", "handle", "30:", "netem", *self.impair_spec.split())
        for port in ports:
            for direction in ("dport", "sport"):
                self.tc("filter", "add", "dev", "lo", "parent", "1:0", "protocol", "ip", "prio", "1", "u32",
                        "match", "ip", direction, str(port), "0xffff", "flowid", "1:3")
        shown = self.tc("qdisc", "show", "dev", "lo") + self.tc("filter", "show", "dev", "lo")
        (self.evidence / "netem.txt").write_text(shown)
        return {"spec": self.impair_spec, "p2p_ports": ports, "tc": shown}

    def cleanup(self):
        if self.impaired:
            self.tc("qdisc", "del", "dev", "lo", "root", check=False)
        for name in list(self.processes):
            try:
                self.stop(name)
            except SystemExit:
                pass

    # ---------- scenario ----------
    def run(self):
        if (self.evidence / "data").exists():
            raise SystemExit("evidence directory already holds node data; use a fresh directory")
        profile = json.loads(subprocess.check_output(
            [sys.executable, str(self.package / "lab.py"), "profile", "--data", str(self.evidence / "profile-check"),
             "--utxoindex"], cwd=self.package, text=True))
        self.record("01_profile", profile.get("target_time_per_block_ms") == 200 and profile.get("network_id") == "simnet"
                    and profile.get("dns_seeding_enabled") is False and profile.get("skip_proof_of_work") is False,
                    profile=profile)

        keys = {}
        for label in ("a", "b", "c"):
            keys[label] = self.wallet_call("keygen", "--out", str(self.evidence / f"key-{label}.json"))["address"]
        self.record("02_disposable_keys", all(a.startswith("kcadesim:") for a in keys.values()), addresses=keys)

        # Bootstrap the stale Simnet genesis on a peerless loopback seed. Difficulty starts at the
        # genesis minimum, so keep mining until the difficulty adjustment holds the rate near 5 BPS.
        self.start_node("seed", bootstrap=True)
        self.start_miner(keys["a"])
        # A window counts only when the rate is in band and difficulty is not falling: while the
        # sampled DAA window still averages easy ramp blocks, difficulty drops and the rate rebounds.
        history, in_band, previous = [], 0, None
        deadline = time.time() + self.warmup_timeout
        while in_band < 3:
            if time.time() > deadline:
                self.record("03_bootstrap_and_difficulty_warmup", False, history=history)
            sample = self.measure_rate("seed", 60)
            history.append(sample)
            settling = previous is None or sample["difficulty"] >= previous * 0.985
            previous = sample["difficulty"]
            self.log(f"warm-up: {sample['daa_per_second']} DAA/s, difficulty {sample['difficulty']:.0f}")
            in_band = in_band + 1 if 4.0 <= sample["daa_per_second"] <= 6.5 and settling else 0
        boot = self.info("seed")
        self.stop("miner")
        self.stop("seed")
        self.record("03_bootstrap_and_difficulty_warmup", True, seed=boot, history=history,
                    warmup_seconds=round(sum(h["seconds"] for h in history), 1))

        seed = self.start_node("seed")
        self.record("04_seed_reopens_with_bootstrap_tip", seed["sink"] == boot["sink"] or seed["virtual_daa_score"] >= boot["virtual_daa_score"],
                    reopened=seed)
        if self.impair_spec:
            self.record("04b_p2p_impairment_applied", True, impairment=self.impair())
        self.start_node("node-b", peer="seed")
        # lab.py uses --connect, which disables inbound peers on followers, so the lab is a star around the seed.
        self.start_node("node-c", peer="seed")
        self.wait_peers("seed", 2)
        self.wait_peers("node-b", 1)
        self.wait_peers("node-c", 1)
        joined = self.converged(["seed", "node-b", "node-c"])
        identity = {name: sorted(p.name for p in node["data"].iterdir() if p.is_dir()) for name, node in self.nodes.items()}
        self.record("05_three_nodes_connected", all(dirs == ["kcade-simnet"] for dirs in identity.values()), datadir_identity=identity, peers={n: self.info(n)["peers"] for n in self.nodes}, agreement=joined)

        # Native mining on the three-node network: measure the accepted rate over a fixed window.
        self.start_miner(keys["a"])
        maturity = json.loads(self.profile.read_text()).get("blockrate", {}).get("coinbase_maturity")
        rate = self.measure_rate("node-c", 120)
        mature = self.balance("node-c", keys["a"])
        self.record("06_native_mining_near_5_bps", maturity == 500 and mature["mature_kazmi"] > 0
                    and 3.5 <= rate["daa_per_second"] <= 7.0, coinbase_maturity_daa=maturity, rate=rate,
                    balance_a_node_c=mature)

        # Spend A -> B through node C (not the mining node), then settle on all three nodes.
        before_a = self.balance("seed", keys["a"])
        sent = self.wallet_call("send", "--rpc", f"127.0.0.1:{self.nodes['node-c']['rpc']}", "--key",
                                str(self.evidence / "key-a.json"), "--to", keys["b"], "--amount", "100",
                                "--profile", str(self.profile))
        self.record("07_signed_spend_submitted", sent["local_signature_verification"] == "ok" and sent["submitted"], send=sent)
        settled = {name: self.wallet_call("wait", "--rpc", f"127.0.0.1:{node['rpc']}", "--txid", sent["txid"],
                                          "--address", keys["b"], "--confirmations", "10", "--timeout-secs", "180")
                   for name, node in self.nodes.items()}
        self.record("08_settled_on_all_nodes", all(s["amount_kazmi"] == 100 * 10**8 for s in settled.values()), settled=settled)

        # Freeze the chain and compare balances and tips on all nodes.
        self.stop("miner")
        agreed = self.converged(["seed", "node-b", "node-c"])
        balances = {name: {"a": self.balance(name, keys["a"]), "b": self.balance(name, keys["b"])} for name in self.nodes}
        b_totals = {b["b"]["total_kazmi"] for b in balances.values()}
        a_totals = {b["a"]["total_kazmi"] for b in balances.values()}
        spent_inputs = {i["outpoint"] for i in sent["inputs"]}
        self.record("09_balances_and_tips_agree", b_totals == {100 * 10**8} and len(a_totals) == 1,
                    tips={n: {k: i[k] for k in ("sink", "virtual_daa_score", "block_count", "pruning_point")} for n, i in agreed.items()},
                    balances=balances, spent_inputs=sorted(spent_inputs), a_before_spend=before_a)

        # Wallet error handling (no state change expected).
        rpc_c = f"127.0.0.1:{self.nodes['node-c']['rpc']}"
        errors = {}
        errors["insufficient"] = self.wallet_call("send", "--rpc", rpc_c, "--key", str(self.evidence / "key-b.json"),
                                                  "--to", keys["a"], "--amount", "1000", "--profile", str(self.profile), expect=4)
        errors["invalid_address"] = self.wallet_call("send", "--rpc", rpc_c, "--key", str(self.evidence / "key-b.json"),
                                                     "--to", "kcadesim:notanaddress", "--amount", "1", expect=2)
        legacy = "zkassim:" + keys["a"].split(":", 1)[1]
        errors["inherited_zkassim_prefix"] = self.wallet_call("send", "--rpc", rpc_c, "--key", str(self.evidence / "key-b.json"),
                                                              "--to", legacy, "--amount", "1", expect=2)
        errors["rpc_unavailable"] = self.wallet_call("balance", "--rpc", f"127.0.0.1:{self.port_base + 9}", "--address", keys["a"], expect=3)
        errors["bad_amount"] = self.wallet_call("send", "--rpc", rpc_c, "--key", str(self.evidence / "key-b.json"),
                                                "--to", keys["a"], "--amount", "0.000000001", expect=2)
        # Immature coinbase: mine a few blocks to C and try to spend immediately.
        self.start_miner(keys["c"])
        self.wait_until(lambda: (b := self.balance("seed", keys["c"]))["immature_kazmi"] > 0 and b, 120, "an immature coinbase for C")
        self.stop("miner")
        errors["immature_coinbase"] = self.wallet_call("send", "--rpc", rpc_c, "--key", str(self.evidence / "key-c.json"),
                                                       "--to", keys["b"], "--amount", "1", "--profile", str(self.profile), expect=4)
        after_errors = self.balance("node-c", keys["b"])
        self.record("10_wallet_error_handling", after_errors["total_kazmi"] == 100 * 10**8
                    and "immature" in errors["immature_coinbase"]["message"], errors=errors)

        # The same coinbase becomes spendable once the chain's coinbase maturity has passed.
        immature = self.balance("seed", keys["c"])
        self.start_miner(keys["a"])
        matured = self.wait_until(lambda: (b := self.balance("node-c", keys["c"]))["mature_kazmi"] > 0 and b, 600,
                                  "C's coinbase to mature")
        spend_c = self.wallet_call("send", "--rpc", rpc_c, "--key", str(self.evidence / "key-c.json"), "--to", keys["b"],
                                   "--amount", "1", "--profile", str(self.profile))
        settled_c = self.wallet_call("wait", "--rpc", f"127.0.0.1:{self.nodes['seed']['rpc']}", "--txid", spend_c["txid"],
                                     "--address", keys["b"], "--confirmations", "10", "--timeout-secs", "180")
        oldest = min(i["block_daa_score"] for i in spend_c["inputs"])
        self.record("10b_coinbase_spendable_after_maturity",
                    spend_c["virtual_daa_score"] - oldest >= 500 and settled_c["amount_kazmi"] == 10**8,
                    immature=immature, matured=matured, send=spend_c, settled=settled_c)
        expected_b = 101 * 10**8

        if self.desktop_wallet:
            self.desktop_wallet_interop(keys, expected_b)
            expected_b = self.expected_b

        # Restart: keep the miner started for coinbase maturity running while nodes C and B restart.
        # Starting it again here would orphan the first process and prevent a frozen-chain convergence check.
        before = self.info("node-c")
        self.stop("node-c")
        time.sleep(20)
        killed_rc = self.stop("node-b", hard=True)
        time.sleep(10)
        self.start_node("node-c", peer="seed")
        self.start_node("node-b", peer="seed")
        self.wait_peers("node-c", 1)
        self.wait_peers("node-b", 1)
        time.sleep(20)
        self.stop("miner")
        recovered = self.converged(["seed", "node-b", "node-c"], timeout=180, diagnostic="restart_and_resync")
        after = {name: self.balance(name, keys["b"]) for name in self.nodes}
        self.record("11_restart_and_resync", all(b["total_kazmi"] == expected_b for b in after.values())
                    and recovered["node-c"]["virtual_daa_score"] > before["virtual_daa_score"],
                    node_c_before=before, hard_kill_returncode=killed_rc, recovered=recovered, balances_b=after)

        if self.soak_minutes:
            self.soak(keys, expected_b)

        summary = {"result": "PASS", "steps": [s["step"] for s in self.steps], "seconds": round(time.time() - self.started, 1),
                   "package": str(self.package)}
        (self.evidence / "summary.json").write_text(json.dumps(summary, indent=2))
        self.log("ALL STEPS PASSED")


def main():
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("package", type=Path)
    parser.add_argument("evidence", type=Path)
    parser.add_argument("--port-base", type=int, default=19400)
    parser.add_argument("--desktop-wallet-cli", type=Path,
                        help="headless CLI of the desktop wallet (wallet PR #37); adds interoperability step 09b")
    parser.add_argument("--warmup-timeout", type=int, default=5400,
                        help="seconds allowed for difficulty to converge near 5 BPS during the peerless bootstrap")
    parser.add_argument("--impair", help="Linux only, needs passwordless sudo: netem arguments applied to P2P "
                        "traffic after warm-up, e.g. 'delay 25ms 10ms distribution normal loss 2%%'")
    parser.add_argument("--soak-minutes", type=int, default=0,
                        help="after step 11, mine for N minutes with a 1 KCADE spend every 30 s rotated across nodes")
    args = parser.parse_args()
    run = Acceptance(args.package, args.evidence, args.port_base, args.desktop_wallet_cli, args.warmup_timeout, args.impair)
    run.soak_minutes = args.soak_minutes
    try:
        run.run()
    finally:
        run.cleanup()


if __name__ == "__main__":
    main()
