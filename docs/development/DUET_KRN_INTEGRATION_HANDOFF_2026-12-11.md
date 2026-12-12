# Duet handoff: KRN reward integration (2026-12-11)

Branch: `duet/krn-reward-integration-20261211` (no PR, nothing merged, nothing activated).

## Base

- `ae13f86` (#183 reward accounting, `claude/project-thread-09m3pn`)
- merged with `7946d24` (#182 KRN model, `claude/project-thread-ehyq4h`) as `dac070f`,
  clean merge, base `bbae567`. Neither PR branch was pushed to.

## Done here

- Settling-block KRN provider hook in the gated ordinal coinbase; fails closed.
- KRN model and slot-ownership tests now compiled for tests, so CI runs them.
- Test-only bridge `processes::krn_integration` and real-DAG test
  `consensus::krn_integration_dag_tests` (unit 1,500 boundary, one draw per settling block,
  winner check, k+4 bound, AllOffline to KCF, exact conservation, reorg, forged payout).
- Decision note: `KRN_WINNER_FREQUENCY_DECISION_2026-12-11.md`.
- Design: `KRN_NODE_INTEGRATION_2026-12-11.md`.

Local results (rustc 1.97): `cargo test -p kaspa-consensus --lib` 299 passed, 0 failed,
3 ignored after the timing change; KRN differential test 121,503 blocks identical; fmt clean; no clippy warnings in `consensus/`. Clippy on this toolchain reports
pre-existing warnings in `crypto/txscript`, untouched here. A mutation that detaches the
provider makes the DAG test fail.

## Owner decisions honored

Dec 11: zero rewards for reds, one KRN winner per settling block, unique ordinal slot
mapping, KRN grace in past median time, concurrent 24 h activation and 72 h uptime. Register
M-, R-, K-, H-, N- items unchanged. 29B cap and 90/10 then 90/8/2 split unchanged.

## Decided 2026-12-11 (after this branch started)

- One KRN lottery winner per settling block (implemented).
- KRN timing: 24 h activation and 72 h uptime run concurrently, earliest reward eligibility
  72 h after registration; grace, unbonding and abandonment unchanged. Implemented in the
  model with boundary tests; see `KRN_TIMING_CLARIFICATION_2026-12-11.md`. This changes
  `krn.rs` and the Python differential model, so the #182 thread's duration audit must merge
  this branch (or take the same change) before it edits the state machine.

## Open for the owner

1. Registration format R1, including the reward script version.
2. Seed derivation K-7 / E1 (notes in the owner's private research).
3. Production KRN id hash.
4. Intra-block KRN event order.
5. Whether an invalid KRN event invalidates its block.
6. Collateral spending while bonded.
7. KRN state for pruning and IBD (notes in the owner's private research).

## Next

The #182 and #183 threads resume on their own branches (duration audit, Dec 11 records,
section 7 tests). When they land new heads, merge them into this branch rather than the
reverse, and re-run `cargo test -p kaspa-consensus --lib krn`.

## Phase 2: unified private Simnet candidate (2026-12-11)

Branch `duet/krn-unified-simnet-candidate-20261211`, built on `duet/krn-reward-integration-20261211`:

- Merges `duet/simnet-windows-launchers-20261211` @ 27fbe5c (Simnet package thread) and #178
  `claude/project-thread-33p76s` @ 86c02a7 (H-2 V2 issuance authentication). Conflicts in
  `processes/mod.rs` and `ci.yaml` were resolved by keeping both sides.
- H-2 compatibility: `krn_integration_h2_v2_issuance_state_matches_ordinal_krn_rewards` runs the
  KRN DAG with the Simnet V2 issuance rule mandatory (1,495 blocks, 10-wide layer, Standard Mode,
  unbond, reorg) and checks on every chain block that the V2 state has minted == paid ==
  `cumulative_kazmi(settled)`, nothing deferred, and that each coinbase carries the parent's
  commitment. Full `kaspa-consensus --lib`: 336 passed.
- `kcade-krn-demo` (feature `krn-demo`, off by default): operator demo on the real consensus
  engine. See `KRN_OPERATOR_GUIDE_2026-12-11.md`. Windows launchers `krn-demo.cmd` and
  `krn-walkthrough.cmd`; `package_mvp.py` copies the binary when present.
- Workflow `krn-demo.yaml`: Linux and Windows build, walkthrough, commands, unit tests; no uploads.

For the Simnet package thread to pick up (owner package workflow in the private wallet repo):

1. Point `core_ref` at a commit of this branch (it already contains the package branch).
2. After the existing `kaspad` build, add a separate step:
   `cargo build --locked --release -p kaspa-consensus --features krn-demo --bin kcade-krn-demo`.
   Never add the feature to the `kaspad` command.
3. Optional smoke: `bin\kcade-krn-demo.exe walkthrough` exits 0 and prints
   "exactly the 29B schedule prefix".

Owner decisions still needed before a networked node can run KRNs: guide section 6.

### Node-level unified candidate (2026-12-11, after Cue's 09:28 direction)

`kaspad` feature `unified-simnet-candidate` and the `--unified-simnet-candidate` switch turn on, on
Simnet only, the finite emission schedule with the M-7 ordinal rule from genesis and the H-2 V2
issuance rule. The operator must pass both reward destinations; nothing is defaulted. KRNs cannot
register in the node until R1 is decided, so the split stays 90/10 after unit 1,500. Details,
run command and evidence: `UNIFIED_SIMNET_CANDIDATE_2026-12-11.md`.

Package thread pickup for a later candidate package (not replacing the current working package):
build `kaspad` with `kaspad/unified-simnet-candidate` added to its features, and have the owner
console pass the switch and two disposable test-wallet addresses. Which addresses to use is the
owner's call.

Next: merge the network identity thread's KASCADE profile here once it is qualified, then re-run
`daemon_unified_simnet_candidate_issues_the_schedule_and_syncs`.
