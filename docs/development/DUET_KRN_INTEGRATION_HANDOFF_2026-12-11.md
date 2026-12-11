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

Local results (rustc 1.97): `cargo test -p kaspa-consensus --lib` 293 passed, 0 failed,
3 ignored; fmt clean; no clippy warnings in `consensus/`. Clippy on this toolchain reports
pre-existing warnings in `crypto/txscript`, untouched here. A mutation that detaches the
provider makes the DAG test fail.

## Owner decisions honored

Dec 11: zero rewards for reds, one KRN winner per qualifying reward block (reading A,
pending confirmation), unique ordinal slot mapping, KRN grace in past median time. Register
M-, R-, K-, H-, N- items unchanged. 29B cap and 90/10 then 90/8/2 split unchanged.

## Open for the owner

1. Winner frequency: per settling block (built) or per rewarded blue.
2. KRN timing: rewards about 96 h after registration (K-4: 24 h activation then 72 h
   qualification) or 72 h.
3. Registration format R1, including the reward script version.
4. Seed derivation K-7 / E1 (raw hash is fragile; hash it).
5. Production KRN id hash.
6. Intra-block KRN event order.
7. Whether an invalid KRN event invalidates its block.
8. Collateral spending while bonded.
9. KRN state commitment for pruning and IBD.

## Next

The #182 and #183 threads resume on their own branches (duration audit, Dec 11 records,
section 7 tests). When they land new heads, merge them into this branch rather than the
reverse, and re-run `cargo test -p kaspa-consensus --lib krn`.
