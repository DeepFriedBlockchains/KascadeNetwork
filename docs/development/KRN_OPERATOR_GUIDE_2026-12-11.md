# KRN operator guide: private Simnet demo (2026-12-11)

TEST ONLY. Private, in-process Simnet. No network, no ports, no keys, no value.
Nothing here activates KRNs, finite emission or the M-7 reward rule on any node or network.

`kcade-krn-demo` lets you operate KASCADE Reward Nodes (KRNs) through their whole lifecycle on the
real consensus engine: registration with 30,000 KCADE collateral, the 24 h activation and 72 h
uptime run side by side, the 1 h grace, rewards, abandonment, the 7 day unbonding and release.
Rewards are real coinbase outputs that consensus validates, and every status line checks total
issuance against the 29B schedule.

## 1. Run it on Windows

From the owner package folder (see section 7 for how it gets there):

| Launcher | What it does |
| --- | --- |
| `krn-walkthrough.cmd` | Scripted lifecycle in about 5 seconds, ends with the issuance check. |
| `krn-demo.cmd` | Interactive `krn>` prompt. Type `help`. |
| `krn-demo.cmd --profile approved` | Prompt with the approved hours (24 h / 72 h / 1 h / 24 h / 168 h). |
| `krn-walkthrough.cmd --profile approved` | Scripted lifecycle with the approved hours, about 90 seconds. |

From a terminal in the same folder you can also pass commands directly, separated by `;`:

```
bin\kcade-krn-demo.exe "register alpha; run 9; status; unbond alpha; run 5; status; verify"
```

The program exits with code 1 if any command failed, so it can be scripted.

## 2. Commands

| Command | Meaning |
| --- | --- |
| `register NAME` | Register a KRN with 30,000 KCADE collateral. Heartbeats start every `heartbeat_minutes`. Refused if NAME is already registered. |
| `run HOURS` | Mine blocks for HOURS of simulated time (decimals allowed, up to 10,000). |
| `status` | Hour, block, reward phase, consensus clock, each KRN's state and rewards, issuance by recipient, schedule check. |
| `offline NAME` | Stop NAME's heartbeats (the node goes offline). |
| `online NAME` | Resume NAME's heartbeats. |
| `unbond NAME` | Request unbonding. Rewards stop once it is accepted; collateral is released after `unbonding_hours`. |
| `verify` | Check issued KCADE against the 29B schedule prefix. |
| `walkthrough` | Run the scripted lifecycle with explanations. |
| `help`, `quit` | |

A registration, heartbeat or unbond is carried by the next block and accepted by the one after.
The demo reports each acceptance or refusal in the `run` output.

## 3. States you will see

| State | Meaning |
| --- | --- |
| registration pending | Waiting for a block to carry it. |
| activating until hour X; uptime streak since hour Y | Activation period running. Uptime already counts (they run side by side). |
| qualifying | Activation done; uptime streak still short of the requirement, or not started. |
| QUALIFIED since hour X; eligible for the lottery | Draws for the 8 % KRN share, one winner per settling block. |
| abandoned | Offline longer than `abandonment_hours`. A heartbeat restarts qualification. |
| unbonding; collateral released at hour X | No rewards. Waiting out the unbonding period. |
| released; collateral returned | Done. |

Reward phases:

- Bootstrap: units 1 to 1,500 pay 90 % miner and 10 % developer.
- Bootstrap continues: after unit 1,500 the split stays 90/10 until the first KRN qualifies.
- Standard: 90 % miner, 8 % to one eligible KRN (or to the KCF when none is eligible), 2 % developer.

## 4. Profiles and configuration

`--profile quick` (default) shortens the durations so a lifecycle fits in minutes. `--profile
approved` uses the approved hours. `--config FILE` reads a JSON file with exactly these fields
(unknown fields are refused):

```
kcade-krn-demo --print-config approved > my-krn.json
```

| Field | approved | quick | Notes |
| --- | --- | --- | --- |
| `blocks_per_hour` | 240 | 240 | Simulated blocks per hour, 240 to 3,600. Block timestamps are spaced 3600 / value seconds. |
| `activation_hours` | 24 | 2 | At least 1. |
| `uptime_hours` | 72 | 6 | At least 1. Runs alongside activation; earliest eligibility is the larger of the two. |
| `grace_hours` | 1 | 1 | At least 1. Measured on the consensus clock (see below). |
| `abandonment_hours` | 24 | 3 | |
| `unbonding_hours` | 168 | 4 | |
| `heartbeat_minutes` | 30 | 30 | 1 to the grace period. |

The collateral (30,000 KCADE) and the 1,500-unit Bootstrap are fixed, not configurable.

### The consensus clock

The grace is measured in past median time (PMT), which consensus derives from block timestamps:
Simnet samples one timestamp every 100 blocks over a 27-sample window, so PMT sits about 1,350
blocks behind the tip and moves in steps of 100 blocks. On a real 10 BPS network that is about 2
minutes. At the demo's 240 blocks per simulated hour it is about 5.6 simulated hours, so a KRN that
goes offline can stay eligible for a few simulated hours before it lapses. `status` prints the
consensus clock next to the block hour, and the walkthrough reports the measured lapse time.
Raising `blocks_per_hour` shrinks the lag but mines more blocks per simulated hour.

## 5. What is real and what is a stand-in

Real, checked by the consensus engine on every block:

- GHOSTDAG, block and coinbase validation, the UTXO set.
- The gated finite emission and the M-7 ordinal reward rule (enabled in this process only).
- The 90/10 Bootstrap and 90/8/2 Standard split, one KRN winner per settling block, KCF fallback.
- KRN state transitions from `consensus/src/processes/krn.rs`: concurrent activation and uptime,
  the PMT grace, abandonment, unbonding and release.
- Issuance equal to the 29B schedule prefix (`cumulative_kazmi`) at every block.

Stand-ins, because the owner has not decided them yet:

- KRN transaction format (R1). Registration, heartbeat and unbond are carried as block metadata,
  not as transactions.
- Collateral is declared at exactly 30,000 KCADE but is not locked by a script.
- The lottery seed is a placeholder. The design notes are in the owner's private research.
- The KRN id hash.

Not in the demo: networking, peers, RPC, wallets, persistence across runs (each run starts from a
fresh genesis in memory and leaves nothing on disk).

## 6. What a networked private Simnet node would still need

These are owner decisions before a node build (`kaspad`) can run KRNs on a private Simnet:

1. R1: the KRN transaction format and the collateral locking rule.
2. What happens to a refused KRN event inside an accepted block.
3. Where per-block KRN state is stored, and how it is committed for IBD and pruning.
4. The lottery seed.
5. Approval to enable finite emission, M-7 and KRNs in a private Simnet node build. The current
   private Simnet package does not enable them.

The demo binary is built with `--features krn-demo` on `kaspa-consensus` only. `kaspad` and the
default consensus build do not contain the demo code paths.

## 7. Building

Linux or Windows, from the repository root:

```
cargo build --locked --release -p kaspa-consensus --features krn-demo --bin kcade-krn-demo
cargo test --locked --release -p kaspa-consensus --lib krn_demo
```

Build it in its own cargo command. If it shares a command with `kaspad`, Cargo would turn the
feature on for `kaspad` too.

`scripts/phase6-simnet/package_mvp.py` copies `kcade-krn-demo` into `bin\` when it is present in
the build directory, adds this guide as `KRN_OPERATOR_GUIDE.md`, and the `krn-*.cmd` launchers come
with the other Windows launchers. The owner's Windows package is assembled in the private wallet
repository's owner-package workflow; that workflow needs one extra build step (the command above,
after the `kaspad` build) and a core commit that contains this branch.

The public CI workflow `krn-demo.yaml` builds the demo on Linux and Windows, runs the walkthrough,
the command checks and the unit tests, and uploads nothing.
