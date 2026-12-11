#!/usr/bin/env python3
"""K-6: wall-clock drift of DAA-score-measured KRN durations under hashrate changes.

Pure simulation of the sampled DAA in consensus/src/processes/difficulty.rs
(`calculate_base_difficulty_bits`) on a linear chain at the 5 BPS target:

* window = last DIFFICULTY_WINDOW_DURATION = 2641 sampled blocks, one sample every
  BPS * DIFFICULTY_WINDOW_SAMPLE_INTERVAL = 20 blocks (constants.rs, bps.rs);
* new_target = avg_target(window minus its earliest sample) * (max_ts - min_ts)
  / (target_time_per_block * sample_rate * (len - 1));
* difficulty only changes when a new sample enters the window;
* block intervals are exponential with mean target_time * (difficulty / hashrate).

Simplifications (stated in output): linear chain, so DAA score == block count (in the real
DAG at 5 BPS, DAA score also counts merged parallel blues, so it tracks total block rate the
same way); floating-point targets; honest timestamps; no launch ceiling or genesis floor.

Usage: python3 -I tools/krn-model/daa_drift.py [seeds]
"""
import collections
import random
import sys

BPS = 5
T = 1.0 / BPS  # target seconds per block
SAMPLE_RATE = BPS * 4
WINDOW = 2641
HOUR_DAA = 3600 * BPS
DURATIONS = {"grace 1h": HOUR_DAA, "verify 30m": HOUR_DAA // 2, "abandon/activation 24h": 24 * HOUR_DAA, "qualification 72h": 72 * HOUR_DAA}


def simulate(hashrate_at, horizon_blocks, seed):
    """Return list of wall-clock timestamps (seconds) of blocks 0..horizon_blocks.
    hashrate_at(t) gives relative hashrate (1.0 = equilibrium) at wall time t."""
    rng = random.Random(seed)
    # Prefill an equilibrium window: difficulty 1.0 (target 1.0), exact 5 BPS spacing.
    samples = collections.deque()
    total_target = 0.0
    for i in range(WINDOW):
        ts = (i - WINDOW) * SAMPLE_RATE * T
        samples.append((ts, 1.0))
        total_target += 1.0
    target = 1.0
    t = 0.0
    times = [0.0]
    for b in range(1, horizon_blocks + 1):
        hr = hashrate_at(t)
        # Expected interval = T * difficulty / hashrate, difficulty = 1 / target.
        t += rng.expovariate(1.0) * T / (target * hr)
        times.append(t)
        if b % SAMPLE_RATE == 0:
            old_ts, old_target = samples.popleft()
            total_target -= old_target
            samples.append((t, target))
            total_target += target
            min_ts, _ = samples[0]
            # average excludes the earliest (minimum-timestamp) sample
            avg = (total_target - samples[0][1]) / (len(samples) - 1)
            measured = max(t - min_ts, 1e-3)
            expected = T * SAMPLE_RATE * (len(samples) - 1)
            target = avg * measured / expected
    return times


def window_wall_hours(times, start_block, length):
    return (times[start_block + length] - times[start_block]) / 3600.0


def honest_heartbeat_lapses(times, cadence_s=1800.0, grace_daa=HOUR_DAA, until_block=None):
    """KRN heartbeats every `cadence_s` wall seconds, included in the next block. Count gaps
    (in DAA score) exceeding grace, i.e. qualification restarts under the K-4 rule."""
    import bisect

    end = times[until_block if until_block else -1]
    lapses, prev, w = 0, None, 0.0  # first heartbeat lands with the hashrate change
    while w < end:
        blk = bisect.bisect_left(times, w)
        if prev is not None and blk - prev > grace_daa:
            lapses += 1
        prev = blk
        w += cadence_s
    return lapses


PMT_SAMPLE_RATE = BPS * 10  # PAST_MEDIAN_TIME_SAMPLE_INTERVAL = 10 s
PMT_WINDOW = 27  # ceil((2 * 132 - 1) / 10) samples (TIMESTAMP_DEVIATION_TOLERANCE = 132)


def pmt_at(times, blk):
    """Past median time (s) of a block: median of the last PMT_WINDOW sampled timestamps.
    Approximation: samples taken every PMT_SAMPLE_RATE blocks by index, honest timestamps."""
    xs = sorted(times[max(blk - PMT_SAMPLE_RATE * i, 0)] for i in range(PMT_WINDOW))
    return xs[len(xs) // 2]


def pmt_heartbeat_lapses(times, cadence_s=1800.0, grace_s=3600.0, until_block=None):
    """Same heartbeats as honest_heartbeat_lapses, but grace measured in past median time
    (owner decision 2026-12-11)."""
    import bisect

    end = times[until_block if until_block else -1]
    lapses, prev, w = 0, None, 0.0
    while w < end:
        blk = bisect.bisect_left(times, w)
        p = pmt_at(times, blk)
        if prev is not None and p - prev > grace_s:
            lapses += 1
        prev = p
        w += cadence_s
    return lapses


SCENARIOS = {
    "steady 1x": lambda t: 1.0,
    "step x2 at t=0": lambda t: 2.0,
    "step x4 at t=0": lambda t: 4.0,
    "step x10 at t=0": lambda t: 10.0,
    "step x0.5 at t=0": lambda t: 0.5,
    "step x0.25 at t=0": lambda t: 0.25,
    "step x0.1 at t=0": lambda t: 0.1,
    "6h on/off x3 rental": lambda t: 3.0 if (t // 21600) % 2 == 0 else 1.0,
    "6h on/off x10 rental": lambda t: 10.0 if (t // 21600) % 2 == 0 else 1.0,
}


def main():
    seeds = int(sys.argv[1]) if len(sys.argv) > 1 else 3
    horizon = 72 * HOUR_DAA + HOUR_DAA * 2
    print("K-6 DAA drift simulation (linear chain, sampled DAA 2641x20 blocks, 5 BPS target)")
    print(f"seeds={seeds}; wall-clock hours for each DAA-measured window starting at the hashrate change\n")
    hdr = f"{'scenario':24} | " + " | ".join(f"{k:>22}" for k in DURATIONS) + " | lapses/72h @30m | @10m | @30m PMT grace | first-hour BPS"
    print(hdr)
    print("-" * len(hdr))
    for name, f in SCENARIOS.items():
        acc = {k: [] for k in DURATIONS}
        lapses, bps1, fast, pmtl = [], [], [], []
        for s in range(seeds):
            times = simulate(f, horizon, 1000 + s)
            for k, d in DURATIONS.items():
                acc[k].append(window_wall_hours(times, 0, d))
            lapses.append(honest_heartbeat_lapses(times, until_block=72 * HOUR_DAA))
            fast.append(honest_heartbeat_lapses(times, cadence_s=600.0, until_block=72 * HOUR_DAA))
            pmtl.append(pmt_heartbeat_lapses(times, until_block=72 * HOUR_DAA))
            import bisect

            bps1.append(bisect.bisect_left(times, 3600.0) / 3600.0)
        cells = []
        for k, d in DURATIONS.items():
            nominal = d / BPS / 3600.0
            mean = sum(acc[k]) / len(acc[k])
            cells.append(f"{mean:8.3f}h ({(mean / nominal - 1) * 100:+6.1f}%)")
        print(f"{name:24} | " + " | ".join(f"{c:>22}" for c in cells) + f" | {min(lapses):>5}..{max(lapses):<5} | {min(fast):>2}..{max(fast):<2} | {min(pmtl):>6}..{max(pmtl):<6} | {sum(bps1) / len(bps1):6.2f}")


if __name__ == "__main__":
    main()
