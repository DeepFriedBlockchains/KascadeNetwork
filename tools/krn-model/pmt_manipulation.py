#!/usr/bin/env python3
"""KRN grace on past median time (PMT): timestamp-manipulation simulation at 5 BPS.

Models the consensus PMT of consensus/src/processes/past_median_time.rs and window.rs:
* sampled window of MEDIAN_TIME_SAMPLED_WINDOW_SIZE = ceil((2*132-1)/10) = 27 timestamps,
  one sample per PAST_MEDIAN_TIME_SAMPLE_INTERVAL = 10 s = 50 blocks at 5 BPS;
* PMT = rounded average of the 11 central sorted timestamps (upper frame on ties);
* validity: timestamp > PMT (post_pow_validation) and timestamp <= now + 132 s
  (pre_ghostdag_validation, against the validating node's clock).

A fraction f of blocks is produced by an attacker. Strategies:
* stall:   timestamp = PMT + 1 ms (oldest allowed) to slow PMT and stretch grace,
* rush:    timestamp = now + 132 s (newest allowed) to speed PMT and shorten grace,
* swing:   alternate rush and stall every 30 min to try to make PMT move backwards.
Honest blocks use the true wall time. Linear chain, exact 5 BPS, sampling by block index.

Reports, per strategy and f: the wall-clock time PMT takes to advance one grace (3,600 s)
(min over heartbeat start points), the longest such time (an offline KRN kept eligible), the
largest PMT decrease between consecutive blocks, and honest 30-minute heartbeat lapses.

Usage: python3 -I tools/krn-model/pmt_manipulation.py
"""
import bisect
import random

BPS = 5
SAMPLE = 10 * BPS
WINDOW = 27
FRAME = 11
TOL_MS = 132_000
GRACE_MS = 3_600_000


def pmt_of(samples):
    xs = sorted(samples)
    n = len(xs)
    f = min(n, FRAME)
    end = (n + f + 1) // 2
    return (sum(xs[end - f:end]) + f // 2) // f


def run(f, strategy, hours=12, seed=1):
    rng = random.Random(seed)
    blocks = int(hours * 3600 * BPS)
    # Equilibrium prefill: honest timestamps, one sample per 10 s before t=0.
    samples = [-(WINDOW - i) * 10_000 for i in range(WINDOW)]
    pmt = pmt_of(samples)
    wall_ms, pmts = [], []
    max_drop = 0
    for b in range(blocks):
        now = b * 1000 // BPS
        attacker = rng.random() < f
        if attacker:
            mode = strategy
            if strategy == "swing":
                mode = "rush" if (now // 1_800_000) % 2 == 0 else "stall"
            ts = pmt + 1 if mode == "stall" else now + TOL_MS
        else:
            ts = now
        ts = max(ts, pmt + 1)  # consensus: timestamp must exceed the block's PMT
        assert ts <= now + TOL_MS
        wall_ms.append(now)
        pmts.append(pmt)
        if b % SAMPLE == 0:
            samples.pop(0)
            samples.append(ts)
            new = pmt_of(samples)
            max_drop = max(max_drop, pmt - new)
            pmt = new
    return wall_ms, pmts, max_drop


def grace_wall_stats(wall_ms, pmts):
    """For heartbeats every 10 min, wall time until PMT exceeds heartbeat PMT + grace,
    using a running-max PMT (the model clamps a regressing PMT)."""
    run_max, m = [], -(1 << 62)
    for p in pmts:
        m = max(m, p)
        run_max.append(m)
    out = []
    for start in range(0, len(pmts) // 2, 600 * BPS):
        target = run_max[start] + GRACE_MS
        i = bisect.bisect_right(run_max, target, lo=start)
        if i < len(pmts):
            out.append((wall_ms[i] - wall_ms[start]) / 1000)
    return min(out), max(out)


def honest_lapses(wall_ms, pmts, cadence_s=1800):
    run_max, m = [], -(1 << 62)
    for p in pmts:
        m = max(m, p)
        run_max.append(m)
    lapses, prev = 0, None
    for b in range(0, len(pmts), cadence_s * BPS):
        if prev is not None and run_max[b] > prev + GRACE_MS:
            lapses += 1
        prev = run_max[b]
    return lapses


def main():
    print("PMT manipulation at 5 BPS (linear chain, exact block rate, 12 h per case)")
    print(f"{'strategy':8} {'f':>5} | {'grace wall min s':>16} {'grace wall max s':>16} | {'max PMT drop ms':>15} | lapses@30m")
    for strategy in ("stall", "rush", "swing"):
        for f in (0.0, 0.1, 0.25, 0.33, 0.4, 0.49, 0.51, 0.6):
            if strategy != "stall" and f == 0.0:
                continue
            wall, pmts, drop = run(f, strategy)
            lo, hi = grace_wall_stats(wall, pmts)
            hi_s = f"{hi:16.0f}" if hi < 11 * 3600 else "  >11 h (stall)"
            print(f"{strategy:8} {f:5.2f} | {lo:16.0f} {hi_s:>16} | {drop:15d} | {honest_lapses(wall, pmts)}")


if __name__ == "__main__":
    main()
