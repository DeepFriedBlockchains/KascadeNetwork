#!/usr/bin/env python3
"""Deterministic model of the KIP-0004 sampled DAA used by KASCADE Simnet.

Purpose: choose a calibrated starting difficulty (genesis bits) for the
experimental KASCADE Simnet genesis, and show how the cold-start warm-up and
the response to sudden hashrate changes depend on it, across a wide range of
miner capabilities (not one cloud machine).

It mirrors `SampledDifficultyManager::calculate_base_difficulty_bits`
(consensus/src/processes/difficulty.rs) for a single selected chain:

* a block is a DAA sample when its DAA score is a multiple of the sample rate;
* the window holds the most recent `window` samples whose blue score lies inside
  `window * sample_rate` of the new block;
* below `min_window` samples the selected parent's bits are reused (genesis bits
  for the first blocks);
* otherwise the sample with the minimum timestamp is removed, the remaining
  targets are averaged, and
  new_target = avg_target * (max_ts - min_ts) / (target_ms * sample_rate * len).

Compact-bits rounding is ignored, and the launch schedule is disabled
(`difficulty_ramp_blocks = 0` on Simnet). Difficulty is expressed as
`D = 1 / target` in arbitrary units; a miner with capability `h` finds blocks at
`h / D` per second, so `D_eq = h / 5` at 5 BPS. A throughput cap models the
node and miner ceiling seen in run 1 of the MVP (~284 blocks/s at difficulty 1).

Usage: daa_warmup_sim.py [--json OUT] [--seeds N]
"""
import argparse
import json
import math
import random
from collections import deque

TARGET_MS = 200
SAMPLE_RATE = 20  # BPS(5) * DIFFICULTY_WINDOW_SAMPLE_INTERVAL(4 s)
WINDOW = 661
MIN_WINDOW = 150
MAX_BPS = 300.0  # node/miner throughput ceiling (MVP run 1 observed ~284)
# Fixed per-block template round trip in ms (0 = none). Models a latency-bound miner, e.g.
# netem 25 ms +/- 10 ms with 2% loss on loopback, observed at ~8 BPS at difficulty 1.
LAT_MS = 0.0

# Reference capability: one bundled zkas-miner thread on the 4-vCPU cloud VM of
# MVP run 2 settled near difficulty ~27,000 at 5 BPS (24,581 at 5.583 BPS).
REF_D_EQ = 27_000.0


def simulate(h_schedule, d0, seconds, seed):
    """h_schedule: list of (start_second, capability). Returns per-second rate trace."""
    rng = random.Random(seed)
    t_ms = 0.0
    samples = deque()  # (blue_score, timestamp_ms, target)
    target_sum = 0.0
    parent_target = 1.0 / d0
    blue = 0
    counts = [0] * (seconds + 1)
    diffs = [0.0] * (seconds + 1)
    sched = sorted(h_schedule)
    while True:
        blue += 1
        # Difficulty for the new block (KIP-0004 sampled, single chain).
        lowest = max(blue - WINDOW * SAMPLE_RATE, 0)
        while samples and samples[0][0] < lowest:
            target_sum -= samples.popleft()[2]
        if len(samples) < MIN_WINDOW:
            target = parent_target
        else:
            oldest = samples[0]
            avg = (target_sum - oldest[2]) / (len(samples) - 1)
            measured = max(samples[-1][1] - oldest[1], 1.0)
            expected = TARGET_MS * SAMPLE_RATE * (len(samples) - 1)
            target = avg * measured / expected
        d = 1.0 / target
        h = [c for (s, c) in sched if s * 1000 <= t_ms][-1]
        rate = min(h / d, MAX_BPS)
        t_ms += max(rng.expovariate(h / d) * 1000.0, 1000.0 / MAX_BPS) + LAT_MS if rate > 0 else 1e9
        sec = int(t_ms // 1000)
        if sec > seconds:
            break
        counts[sec] += 1
        diffs[sec] = d
        if blue % SAMPLE_RATE == 0:
            samples.append((blue, t_ms, target))
            target_sum += target
        parent_target = target
    return counts, diffs


def windows(counts, size=60):
    return [sum(counts[i:i + size]) / size for i in range(0, len(counts) - size + 1, size)]


def settle_time(counts, start=0, band=(4.0, 6.0), hold=10):
    """First minute boundary after `start` from which `hold` consecutive 60 s
    windows stay inside the band. Returns seconds or None."""
    w = windows(counts[start:])
    for i in range(len(w) - hold + 1):
        if all(band[0] <= x <= band[1] for x in w[i:i + hold]):
            return start + i * 60
    return None


def bits_for(d_rel):
    return d_rel


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--json")
    ap.add_argument("--seeds", type=int, default=3)
    a = ap.parse_args()
    capabilities = [0.25, 0.5, 1, 2, 4, 8, 16, 32]  # multiples of one reference cloud thread
    d0s = [1, 4096, 8192, 16384, 32768]
    horizon = 7200
    out = {"model": "KIP-0004 sampled DAA, single chain", "ref_d_eq": REF_D_EQ, "cold_start": [], "step": []}
    print("Cold start: minutes until 10 consecutive 60 s windows stay in 4-6 BPS (median of seeds); first-minute BPS")
    print("D0      " + "".join(f"{c:>9}x" for c in capabilities))
    for d0 in d0s:
        row = []
        for c in capabilities:
            h = c * REF_D_EQ * 5
            ts, first = [], []
            for s in range(a.seeds):
                counts, _ = simulate([(0, h)], d0, horizon, seed=1000 * s + 7)
                st = settle_time(counts)
                ts.append(st if st is not None else math.inf)
                first.append(sum(counts[:60]) / 60)
            ts.sort()
            med = ts[len(ts) // 2]
            row.append(med)
            out["cold_start"].append({"d0": d0, "capability": c, "settle_s": None if med == math.inf else med,
                                      "first_minute_bps": round(sorted(first)[len(first) // 2], 2)})
        print(f"{d0:<8}" + "".join(f"{('>120' if v == math.inf else round(v / 60, 1)):>10}" for v in row))
    # Sudden hashrate changes from equilibrium: x4 up and /4 down at t=3600 s.
    print("\nStep response at t=60 min (D0=4096): minutes to re-settle in 4-6 BPS; peak/trough 60 s BPS")
    for c in [1, 8]:
        for factor in [4.0, 0.25]:
            h = c * REF_D_EQ * 5
            res = []
            for s in range(a.seeds):
                counts, _ = simulate([(0, h), (3600, h * factor)], 4096, 3600 + 5400, seed=1000 * s + 11)
                st = settle_time(counts, start=3600)
                w = windows(counts[3600:3600 + 1800])
                res.append((st - 3600 if st is not None else math.inf, max(w), min(w)))
            res.sort()
            m = res[len(res) // 2]
            out["step"].append({"capability": c, "factor": factor, "resettle_s": None if m[0] == math.inf else m[0],
                                "peak_bps": round(m[1], 2), "trough_bps": round(m[2], 2)})
            print(f"  capability {c}x, hashrate x{factor}: {('>90' if m[0] == math.inf else round(m[0] / 60, 1))} min, "
                  f"peak {m[1]:.1f}, trough {m[2]:.1f}")
    # Warm-up as a function of the mismatch ratio r = D_eq / D0 (capability-independent).
    print("\nRatio sweep: r = D_eq / D0 -> median minutes to settle; first-minute BPS")
    for r in [0.5, 0.67, 0.8, 1.0, 1.25, 1.5, 2.0, 3.0, 4.0, 8.0, 64.0, 27000.0]:
        d0 = 8192.0
        h = r * d0 * 5
        ts, first = [], []
        for s in range(a.seeds):
            counts, _ = simulate([(0, h)], d0, horizon, seed=1000 * s + 3)
            st = settle_time(counts)
            ts.append(st if st is not None else math.inf)
            first.append(sum(counts[:60]) / 60)
        ts.sort()
        med = ts[len(ts) // 2]
        out.setdefault("ratio", []).append({"r": r, "settle_s": None if med == math.inf else med,
                                            "first_minute_bps": round(sorted(first)[len(first) // 2], 2)})
        print(f"  r={r:<8} {('>120' if med == math.inf else round(med / 60, 1))} min, first minute {sorted(first)[len(first)//2]:.1f} BPS")
    if a.json:
        with open(a.json, "w") as f:
            json.dump(out, f, indent=1)


if __name__ == "__main__":
    main()
