#!/usr/bin/env python3
"""Independent Python implementation of the KRN lifecycle rules (owner decisions K-1..K-4)
and a differential test against the Rust reference model (`driver.rs`).

Written from the decision text, not translated from krn.rs: each record computes its next
scheduled transition and the registry replays transitions in time order. Usage:

    rustc --edition 2024 -O tools/krn-model/driver.rs -o /tmp/krn-driver
    python3 -I tools/krn-model/krn_diff.py /tmp/krn-driver [schedules] [blocks]

Exits non-zero on the first divergence and prints both lines.
"""
import random
import subprocess
import sys

HOUR = 3600 * 5  # DAA score per hour at 5 BPS (K-6, experimental)
ACTIVATION, QUALIFICATION, GRACE, ABANDON, UNBOND = 24 * HOUR, 72 * HOUR, HOUR, 24 * HOUR, 7 * 24 * HOUR
GRACE_PMT_MS = 3_600_000  # isolated dual-clock rule: PMT and DAA must both exceed grace
COLLATERAL = 30_000 * 100_000_000
CAP = 300
U64 = (1 << 64) - 1


def placeholder_id(n):
    """The placeholder FNV id (krn.rs `krn_id`) for outpoint (tx = n big-endian || zeros, 0)."""
    data = b"KASCADE/KRN-ID/v0-PLACEHOLDER" + b"\x00" + n.to_bytes(4, "big") + bytes(28) + (0).to_bytes(4, "little")
    out = b""
    for lane in range(4):
        h = 0xCBF29CE484222325 ^ ((lane * 0x9E3779B97F4A7C15) & U64)
        for b in data:
            h = ((h ^ b) * 0x100000001B3) & U64
        out += h.to_bytes(8, "big")
    return out


def key(n):
    return n.to_bytes(4, "big") + b"\xaa" * 28


class Krn:
    def __init__(self, n, key_, now, seq):
        self.n, self.key, self.seq = n, key_, seq
        self.phase, self.at = "act", now + ACTIVATION  # phase-specific score
        self.last = None  # DAA of last accepted heartbeat
        self.last_pmt = None  # PMT of last accepted heartbeat
        self.activated = None
        # Owner clarification 2026-12-11: the 24 h activation and the 72 h uptime run
        # concurrently, so heartbeats count from registration; `streak` is the first heartbeat
        # of the current streak while still activating.
        self.streak = None

    def next_transition(self, t, pmt):
        """(score, new_phase, new_at) of the next timed transition, or None. A grace lapse is
        judged on both step clocks and takes effect when both deadlines have passed."""
        lapsed = (self.phase in ("qs", "ok") or (self.phase == "act" and self.streak is not None)) and t - self.last > GRACE and pmt - self.last_pmt > GRACE_PMT_MS
        if self.phase == "act":
            if lapsed:
                return (-1, "act-lapse", None)
            if self.streak is not None:
                return (self.at, "qs", self.streak)  # uptime already running when activation ends
            return (self.at, "qn", None)
        if lapsed:
            return (-1, "qn", None)
        if self.phase == "qs":
            done = self.at + QUALIFICATION
            return (done, "ok", done)
        if self.phase == "ok":
            return None
        if self.phase == "qn":
            ref = self.last if self.last is not None else self.activated
            return (ref + ABANDON, "ab", None)
        if self.phase == "ub":
            return (self.at, "rel", None)
        return None

    def run_until(self, t, pmt):
        while True:
            nxt = self.next_transition(t, pmt)
            if nxt is None or nxt[0] > t:
                return
            score, phase, at = nxt
            if phase == "act-lapse":
                self.streak = None
                continue
            if self.phase == "act":
                self.activated = score
                self.streak = None
            self.phase, self.at = phase, at


class Registry:
    def __init__(self):
        self.now, self.pmt, self.seq, self.krns = 0, 0, 0, {}

    def clock(self, t, pmt):
        if t < self.now:
            raise ValueError("OutOfOrder")
        pmt = max(pmt, self.pmt)  # grace clock = running max of consensus PMT
        for k in self.krns.values():
            k.run_until(t, pmt)
        self.now, self.pmt = t, pmt

    def register(self, t, n, key_, ok):
        if not ok:
            return "CollateralMismatch"
        kid = placeholder_id(n)
        if kid in self.krns:
            return "DuplicateId"
        if any(k.phase != "rel" and k.key == key_ for k in self.krns.values()):
            return "DuplicateServiceKey"
        self.krns[kid] = Krn(n, key_, t, self.seq)
        self.seq += 1
        return "ok"

    def heartbeat(self, t, n, key_):
        k = self.krns.get(placeholder_id(n))
        if k is None:
            return "UnknownKrn"
        if k.key != key_:
            return "ServiceKeyMismatch"
        if k.last == t:
            return "ReplayedHeartbeat"
        if k.phase == "act":
            if k.streak is None:
                k.streak = t
        if k.phase in ("ub", "rel"):
            return "NotBonded"
        if k.phase == "ab":
            k.seq, self.seq = self.seq, self.seq + 1  # loses queue priority
            k.phase, k.at = "qs", t
        elif k.phase == "qn":
            k.phase, k.at = "qs", t
        k.last, k.last_pmt = t, self.pmt
        return "ok"

    def unbond(self, t, n):
        k = self.krns.get(placeholder_id(n))
        if k is None:
            return "UnknownKrn"
        if k.phase in ("ub", "rel"):
            return "NotBonded"
        k.phase, k.at = "ub", t + UNBOND
        return "ok"

    def block(self, t, pmt, events):
        self.clock(t, pmt)

        def canon(e):
            if e[0] == "R":
                c = COLLATERAL if e[3] else COLLATERAL + 1
                return (0, placeholder_id(e[1]), c.to_bytes(8, "big") + key(e[2]) + bytes([e[1] & 0xFF]))
            if e[0] == "H":
                return (1, placeholder_id(e[1]), key(e[2]))
            return (2, placeholder_id(e[1]), b"")

        res = []
        for e in sorted(events, key=canon):
            if e[0] == "R":
                res.append(self.register(t, e[1], key(e[2]), e[3]))
            elif e[0] == "H":
                res.append(self.heartbeat(t, e[1], key(e[2])))
            else:
                res.append(self.unbond(t, e[1]))
        return res

    def line(self, res):
        recs = []
        for kid in sorted(self.krns):
            k = self.krns[kid]
            st = {"act": f"act:{k.at}:{'-' if k.streak is None else k.streak}", "qs": f"qs:{k.at}", "qn": "qn", "ok": f"ok:{k.at}", "ab": "ab", "ub": f"ub:{k.at}", "rel": "rel"}[k.phase]
            last = "None" if k.last is None else f"Some({k.last})"
            recs.append(f"{k.n}:{st}:{k.seq}:{last}")
        qualified = sorted((k for k in self.krns.values() if k.phase == "ok"), key=lambda k: (k.at, k.seq, placeholder_id(k.n)))
        eligible = sorted(qualified[:CAP], key=lambda k: placeholder_id(k.n))
        waiting = qualified[CAP:]
        return f"{self.now} | {','.join(res)} | {';'.join(recs)} | {','.join(str(k.n) for k in eligible)} | {','.join(str(k.n) for k in waiting)}"


def schedule(rng, nkrn, nblocks):
    t, pmt, blocks = 0, 0, []
    for _ in range(nblocks):
        dt = rng.choice([0, 1, rng.randrange(HOUR), rng.randrange(3 * HOUR), GRACE, GRACE + 1, rng.randrange(30 * HOUR)])
        t += dt
        # PMT runs at a random 0x..4x of the nominal 200 ms/DAA, with exact-grace edges.
        pmt += rng.choice([dt * 200, dt * 100, dt * 400, dt * 800, 0, GRACE_PMT_MS, GRACE_PMT_MS + 1, rng.randrange(GRACE_PMT_MS)])
        if rng.random() < 0.05:  # consensus PMT can dip; the model clamps to the running max
            pmt = max(0, pmt - rng.randrange(70_000))
        evs = []
        for _ in range(rng.randrange(5)):
            n = rng.randrange(nkrn)
            r = rng.randrange(24)
            if r < 2:
                evs.append(("R", n, n, 1))
            elif r == 2:
                evs.append(("R", n, n, 0))
            elif r == 3:
                evs.append(("R", n, rng.randrange(nkrn), 1))
            elif r == 4:
                evs.append(("U", n))
            elif r == 5:
                evs.append(("H", n, rng.randrange(nkrn)))
            else:
                evs.append(("H", n, n))
        blocks.append((t, pmt, evs))
    return blocks


def cap_schedule(rng, nkrn, nblocks):
    """Many KRNs heartbeating at ~30 min with occasional misses, so the 300 cap, the waiting
    queue, promotions, lapses and requalification are all exercised."""
    blocks = [(0, 0, [("R", n, n, 1) for n in range(nkrn)])]
    t = ACTIVATION
    pmt = ACTIVATION * 200
    for _ in range(nblocks):
        evs = [("H", n, n) for n in range(nkrn) if rng.random() < 0.997]
        if rng.random() < 0.05:
            evs.append(("U", rng.randrange(nkrn)))
        if rng.random() < 0.05:
            evs.append(("R", nkrn + rng.randrange(50), nkrn + rng.randrange(50), 1))
        blocks.append((t, pmt, evs))
        r = rng.random()
        step_s = 1_800 if r < 0.99 else 3_600 if r < 0.998 else 3_601
        pmt += step_s * 1_000
        t += step_s * 5 * rng.choice([1, 1, 1, 2, 4])  # hashrate swings move DAA, not PMT
    return blocks


def encode(blocks):
    lines = []
    for t, pmt, evs in blocks:
        lines.append(f"B {t} {pmt}")
        for e in evs:
            lines.append(" ".join(str(int(x)) if not isinstance(x, str) else x for x in e))
        lines.append("E")
    return "\n".join(lines) + "\n"


def main():
    driver = sys.argv[1]
    schedules = int(sys.argv[2]) if len(sys.argv) > 2 else 200
    nblocks = int(sys.argv[3]) if len(sys.argv) > 3 else 600
    total = 0
    seen = set()
    for s in range(schedules + 3):
        rng = random.Random(s)
        if s < schedules:
            blocks = schedule(rng, rng.choice([3, 8, 20]), nblocks)
        else:
            blocks = cap_schedule(rng, 330, 500)
        got = subprocess.run([driver], input=encode(blocks), capture_output=True, text=True, check=True).stdout.splitlines()
        reg = Registry()
        for i, (t, pmt, evs) in enumerate(blocks):
            want = reg.line(reg.block(t, pmt, evs))
            if got[i] != want:
                print(f"DIVERGENCE schedule {s} block {i}\n rust:   {got[i]}\n python: {want}")
                sys.exit(1)
            total += 1
            seen.update(k.phase for k in reg.krns.values())
            if want.split(" | ")[4]:
                seen.add("waiting-queue")
            if any(r != "ok" for r in want.split(" | ")[1].split(",") if r):
                seen.add("rejections")
    print(f"OK: {schedules}+3 schedules, {total} blocks, identical per-block state; covered {sorted(seen)}")


if __name__ == "__main__":
    main()
