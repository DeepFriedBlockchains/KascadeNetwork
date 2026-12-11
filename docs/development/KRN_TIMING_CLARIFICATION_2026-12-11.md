# KRN qualification timing clarification (owner decision, 2026-12-11)

Status: **APPROVED by the owner on 2026-12-11** for the isolated, test-only KRN model.
Not activated on any network.

## The rule

- The 24-hour activation requirement and the 72-hour uptime requirement run
  **concurrently**, both starting at registration.
- A KRN becomes eligible for rewards once both are satisfied. With continuous heartbeats from
  registration, the earliest reward eligibility is **72 hours after registration**.
- Unchanged: the 1-hour grace period (measured in past median time, decision K6-1), the
  7-day unbonding delay and the 24-hour abandonment rule.

This replaces the earlier sequential reading of K-4 (24 h activation, then 72 h
qualification, so about 96 h), which the model implemented before this decision.

## What the model does now (`consensus/src/processes/krn.rs`)

- Heartbeats are accepted while `Activating`. The first one starts the uptime streak
  (`Activating { until, streak_start }`).
- A gap longer than grace inside the activation window resets the streak, exactly as after
  activation; a gap of exactly grace does not.
- When activation completes, a running streak carries over into `Qualifying`.
- A KRN is `Qualified` at `max(streak_start + 72 h, registration + 24 h)`. With the nominal
  durations the uptime term always binds; the activation term binds only if the uptime
  requirement were ever shorter.
- Abandonment still counts 24 h of continuous offline time from the last heartbeat, or from
  activation if the KRN never heartbeated (so a KRN that never heartbeats is abandoned 48 h
  after registration, as before).
- `KrnError::NotActivated` is no longer produced.
- The model encoding moves to version 2 (new tag 7: activating with a running streak).

## Boundary tests

- `krn_timing_earliest_eligibility_is_72h_after_registration`: not eligible one DAA before
  72 h, eligible exactly at 72 h.
- `krn_timing_uptime_counts_from_first_heartbeat`: first heartbeat at 10 h, just before 24 h,
  at 24 h and at 30 h; eligibility exactly 72 h after each.
- `krn_timing_activation_binds_when_longer_than_uptime`: activation still gates eligibility.
- `krn_timing_grace_applies_during_activation`: exactly grace keeps the streak, grace plus one
  restarts it.
- `krn_timing_abandonment_and_unbonding_unchanged`: 24 h abandonment and 7-day unbonding.
- `krn_encoding_round_trips_an_activating_streak`.
- Real DAG (`krn_integration_dag_tests`): with shrunk durations, eligibility starts exactly
  one uptime period after the first accepted heartbeat.
- Differential test `tools/krn-model/krn_diff.py` (independent Python model updated to the
  same rule): 203 schedules, 121,503 blocks, identical per-block state, including records that
  are activating with a running streak.

## Isolated dual-clock grace amendment (2026-12-11)

The owner subsequently directed isolated private Simnet development to require **both**
the PMT gap and the DAA-score gap to exceed their respective one-hour thresholds before
a heartbeat lapse. This supersedes the PMT-only grace sentence above for this isolated
candidate; it does not activate a consensus rule. The DAA threshold comes from the
selected profile (18,000 at 5 BPS), not a hard-coded network-wide constant. PMT remains
a running maximum along the selected chain to handle PMT regressions.

Implementation branch: `codex/krn-dual-clock-private-simnet-20261211`, based on
`096a512c113d8bd7051c96780e25ccd65c4593c7`. The reference model and independent
Python differential model were changed together. The model registry encoding was bumped
from version 2 to 3 so snapshots made under the prior rule cannot silently decode under
the new semantics. Boundary tests cover slow-chain PMT-only excess and exact DAA grace.

Validation: source inspection only. Rust and Python executables are unavailable in the
current local environment, and no checks ran on the branch at this handoff. The next
assignment is to run the focused `krn.rs` Rust test binary and the independent
`krn_diff.py` comparison in a trusted checkout, then inspect any failures before
integrating with the native Simnet candidate. Preserve the previously green results for
the unchanged base commit; they do not qualify this branch.

Unresolved owner contracts remain: registration encoding and reward script version,
service-key authorization, actual collateral locking and non-slashing unbond behavior,
lottery seed and manipulation policy, deterministic event order, invalid event effect,
pruned-state authentication, and reward-accounting residuals. No implementation in this
branch resolves those decisions.
