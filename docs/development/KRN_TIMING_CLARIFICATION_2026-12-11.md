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
