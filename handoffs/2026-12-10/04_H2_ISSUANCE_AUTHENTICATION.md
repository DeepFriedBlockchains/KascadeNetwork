# 04 — H-2 historical issuance authentication (isolated Simnet)

Written 2026-12-10 ~11:35 UTC at closeout. Standalone: a new agent needs only this file and the repository.

## Assignment
Make historical issuance verifiable by every node without trusting a developer, checkpoint or peer (owner decision **H-2**, `docs/OWNER_DECISIONS.md`). Work is an **isolated Simnet experiment**: the rule is active only when a `Config` flag is set **and** the network is Simnet; kaspad exposes no flag.

## Repository and visibility
- `DeepFriedBlockchains/KascadeNetwork` (**public**; CI is free but slow — Test Suite 50–80 min, do not treat < 90 min as stuck).
- Nothing in this assignment is confidential. Do **not** put Phase 7 material here.

## Branches, commits, PRs
| What | Branch | Head | Notes |
|---|---|---|---|
| V1 rule + adversarial hardening + CI fix | `claude/project-thread-33p76s` (draft **PR #178**, base `feat/phase6-pruned-issuance-authentication-20261210` = PR #175 @ `d01008c`) | `b8f4235` | Keep draft. Never merge or activate. |
| V2 incremental state (mandatory commitments) | `claude/h2-v2-incremental-20261210` | see head commit of that branch (V2 code = `3bccd04`, stacked on `b8f4235`) | Not a PR yet. Head commit is `[skip ci]`, so no CI has run on V2. |
| Independent (non-author) review of V1 @ `74f449b` | `claude/project-thread-yj96zi` | `b65c9eb` | Doc `docs/development/PHASE6_H2_INDEPENDENT_REVIEW_2026-12-10.md`; adds `#[ignore]` failing tests pinning R-1, R-2 and V2 mandatory carriage. |
| Patch backups | `/mnt/project-files/h2-v2/rebased-on-b8f4235/` (project files, not git) | — | Same as the V2 branch. |

Commit chain: `52a6c4d` V1 rule → `5d1cccb` clippy → `74f449b` hardening + incremental model → `b8f4235` CI flake fix → `d993598` V2 → `78cb456` V2 fail-stop / one-step auth / pruning-point import → `a8d7a18` V2 doc → `3bccd04` V2 pruning-test wait.

## CI
- Run 48519885473 on `74f449b`: all jobs passed except **Test Suite failed** in `real_pruning_keeps_verifying_from_self_contained_replay_records` (`pp_index > 20`). Root cause: the pruning processor runs asynchronously on coalesced sink messages; the test asserted before it caught up. Reproduced locally by injecting a 700 ms delay into `advance_pruning_point_if_possible` (old test fails at the same line; fixed test passes).
- Run **48529295961** on `b8f4235`: all 7 other jobs passed. **Test Suite: 1644 of 1645 passed**, and every H-2 test passed, including the fixed pruning test. The one failure was `consensus::factory::tests::staging_cleanup_recovers_after_process_exit` (`factory.rs:559`): its child process was killed by a signal (exit code None). That file is not touched by #178; the same test passed on the `74f449b` run and 30 of 30 times locally. Failed job re-run 11:36 UTC (attempt 2): **all 8 jobs green at 12:27 UTC**, so #178 CI on `b8f4235` is complete. If the test fails again, treat it as a separate flaky-test issue introduced in `ca6e7c3`, and do not weaken it.
- (Run 48529286174 is a cancelled duplicate from the concurrency group, not a failure.)
- Read it: `gh api repos/DeepFriedBlockchains/KascadeNetwork/actions/runs/48529295961/jobs --jq '.jobs[]|[.name,.conclusion]|@tsv'`; failed-job log: `gh api repos/DeepFriedBlockchains/KascadeNetwork/actions/jobs/<job_id>/logs`.

## Verified locally (not CI)
- `b8f4235`: `cargo test -p kaspa-consensus --lib` 230 passed, 0 failed, 2 ignored; no clippy findings in kaspa-consensus.
- `3bccd04` (V2): 238 passed, 0 failed, 2 ignored. Mutation check (state comparison disabled) makes all 3 relevant V2 tests fail.
- Environment: `apt-get install -y protobuf-compiler`; debug build ~10 min on 4 cores. Local clippy on the pinned toolchain reports pre-existing errors in `kaspa-txscript` (not this work; CI Lints passes).

## Design summary
- **V1** (`consensus/src/processes/issuance_commitment_rule.rs`): coinbase `extra_data` may carry a 34-byte field `u16 LE 1 || digest`; verified against an O(chain) replay of locally stored per-block settlement records (prefix 98). Known defects from review: **R-1** one unreadable parent record severs replay for all descendants; **R-2** a local replay fault becomes permanent `DisqualifiedFromChain`. Documented, not fixed in V1 (V2 replaces it).
- **V2** (`consensus/src/processes/incremental_issuance_state.rs`, `pipeline/virtual_processor/{utxo_validation.rs,simnet_issuance_audit.rs}`, `model/stores/simnet_issuance_replay.rs`): state `S(b) = {network_id, tip, selected_index, history_root, claim_count, minted, paid, deferred}` stored per chain block (prefix 99). Every block **must** carry `u16 LE 2 || commitment(S(selected parent))`; missing/malformed/unsupported/stale/incorrect → `RuleError::BadSimnetIssuanceCommitment`. O(mergeset) per block. One-step authentication of the parent state against the grandparent + parent coinbase. Local DB faults **panic (fail-stop)** instead of judging the block. Startup audit/repair (`audit_and_repair_simnet_issuance_states`). Pruning-point import API (`import_simnet_issuance_v2_state`, test/staging only) authenticated by the PoW-bound field in the selected child's coinbase + conservation + schedule bound.
- **Honest-majority limit (must stay documented):** a fresh pruned receiver can authenticate S(pruning point) only to the extent the header chain carrying the committing coinbase has majority PoW. An attacker with majority hashrate can commit a forged state; conservation and schedule bounds limit, but do not eliminate, the damage. See `docs/development/PHASE6_H2_V2_INCREMENTAL_STATE_2026-12-10.md` and `PHASE6_H2_ADVERSARIAL_REVIEW_2026-12-10.md`.

## Relevant files
`consensus/src/processes/{issuance_commitment_rule.rs,incremental_issuance_state.rs}`, `consensus/src/model/stores/simnet_issuance_replay.rs`, `consensus/src/pipeline/virtual_processor/{processor.rs,utxo_validation.rs,simnet_issuance_audit.rs}`, `consensus/src/consensus/{mod.rs,test_consensus.rs,simnet_issuance_rule_tests.rs,simnet_issuance_v2_tests.rs}`, `consensus/core/src/config/mod.rs`, `consensus/core/src/errors/block.rs`, `database/src/registry.rs` (prefixes 98, 99), docs `docs/development/PHASE6_H2_*_2026-12-10.md`.

## Reproduce
```
git fetch origin claude/h2-v2-incremental-20261210 && git checkout FETCH_HEAD
cargo test -p kaspa-consensus --lib simnet_issuance     # V1 + V2 focused
cargo test -p kaspa-consensus --lib                     # full: expect 238 passed, 2 ignored
```

## Status update 2026-12-11 ~01:00 UTC (restart directive, section 4B)
#178 head **`e07342c`** (stacked: `93453af` pruning, `7928294` reviewer's V2 review cherry-picked, `7ff0671` V2R fixes, `e07342c` P2P import). CI: `7ff0671` run 48628493050 **8/8 green**; `e07342c` CI pending at push time (read `gh api "repos/DeepFriedBlockchains/KascadeNetwork/actions/runs?head_sha=e07342c..."`). Patch backup: `/mnt/project-files/h2-v2/p2p-import/`.

Done since the closeout:
- **Pruning of issuance history:** the pruning processor deletes V2 states and records below the pruning point (V2 only; V1 keeps them). The startup audit never searches below the pruning point (V2R-3). Test `v2_prunes_history_below_the_pruning_point_and_survives_reorg_and_restart` (reorg right above the pruning point, a later pruning-point move, restart, conservation). Mutations caught (no deletion; no audit floor -> startup panic).
- **Reviewer findings** (non-author review on `claude/project-thread-yj96zi`, doc `PHASE6_H2_V2_INDEPENDENT_REVIEW_2026-12-10.md`, re-review addendum `8106cf8` found no new defects): V2R-2/3/5/6 fixed and their tests un-ignored; V2R-1 made safe (an unsettleable sink makes the node refuse to start instead of overwriting the state); **re-deriving the sink record from block data is still open** (reviewer test `v2r1` stays ignored with that reason).
- **V2R-4 closed: fresh pruned receiver over P2P.** New messages RequestPruningPointIssuanceState / PruningPointIssuanceState (proto fields 90/91). IBD imports the pruning point's state before marking the UTXO set stable; consensus accepts it only if it decodes strictly and equals the PoW-bound field in the pruning point's selected child. Daemon test `daemon_h2_v2_fresh_pruned_receiver_imports_authenticated_issuance_state` (feature `h2-simnet-issuance-v2-experiment`, **not run by CI**, which doesn't enable the feature): a fresh node rejects a flipped history root, a withheld state and trailing bytes, then syncs from the honest peer and follows new blocks. Passes locally in 31 s; with the IBD step disabled the receiver never syncs.
- **Benchmark** `v2_long_chain_cost_benchmark` (ignored; manual). Debug build, 600 blocks with 2-block mergesets: V2 +15% per-block time; records+states peak 130 entries / 22.5 KB vs ~1,200 entries unpruned. A 10k-block `--release` run was cut off by an environment restart; not yet measured.

Trust list (reviewer note 3, keep in the doc): once its predecessor is pruned, the pruning point's own state is authenticated only by (a) the startup audit against its child's field, or (b) for imported states, the import checks. Stock Simnet has the dev fee off, so the dev-accrual tie-break never discriminates there and any sink disagreement is a refused start (reviewer note 1). Because pruning-point IBD now works, "resync" is a working recovery (reviewer note 2 resolved by V2R-4).

## Status update 2026-12-11 ~01:30 UTC
#178 head **`6f47599`** (CI started on push; e07342c's run 48686295524 was superseded). Re-review `a861784` (non-author) of the P2P import: sound; new **V2R-8** (restart mid fresh-pruned IBD refused to start) **fixed** in `6f47599`, with the reviewer's test un-ignored plus an absent-state test. Issuance P2P messages (90/91) are now routed only when V2 is active on Simnet. Operator note: a syncer built before `e07342c` does not know message 90, so a V2 receiver's IBD with it fails and it tries another peer; run one build across the private Simnet.

## Status update 2026-12-11 ~05:45 UTC
#178 head **`86c02a7`** (CI started on push). `6f47599` CI run 48689637698 **8/8 green**. Non-author re-review of 6f47599 (`0a9eb0c`): no new defects; low residual: at the "sink == imported pruning point" restart, the present state is accepted without comparing it against a child body that may already be present.
- `ee58994` ([skip ci]) added the release benchmark width parameter and the design-doc update, but **by mistake reverted the V2R-8 fix**; `86c02a7` restores it (code identical to 6f47599 except the benchmark). Read CI on 86c02a7 before building on it.
- Release benchmark (manual, ignored test): width 2, 10,000 blocks +8.7%/block, records+states flat 130 entries / 22.5 KB; width 8 +2.6%; width 16 +0.4%. Raw: `/mnt/project-files/h2-v2/bench/release-bench-20261211.txt`. Design doc `docs/development/PHASE6_H2_V2_INCREMENTAL_STATE_2026-12-10.md` is current.
- Still open: re-derive an unusable sink record from block data (V2R-1 full recovery); run the daemon test in CI (feature-gated, not compiled by CI); side-branch state audit; the low residual above.

## Status update 2026-12-11 ~16:00 UTC (Dec 11 campaign, section 6)
Commits on #178 after `86c02a7` (86c02a7 itself got no CI run; it differs from green 6f47599 only in docs and an ignored benchmark):
- `c7ff06d` **V2R-1 closed: records re-derived from block data.** The startup audit rebuilds a chain block's settlement record from its own validated data (coinbase body, GHOSTDAG data, non-DAA mergeset, merged coinbase subsidies, DAA score, dev accrual before/after); mergeset fees are not needed because validation already checked the reconciliation identity. Sink: missing/undecodable/wrong record rewritten when the re-derived state agrees with every other usable source; stored state + record consistently tampered -> refuse to start. Mid-chain: state + record both corrupt -> repaired (was refused). Reviewer test `v2r1` un-ignored and passing; new test with a signed fee-bearing spend; re-derivation reproduces records exactly over dev payouts and red/non-DAA merges.
- `3ccde4c` **Daemon dishonest-syncer test now runs in CI** (focused step in `ci.yaml`, branch-gated to `claude/project-thread-33p76s`, `--features h2-simnet-issuance-v2-experiment`). CI run 48813244206 on 3ccde4c: see below.
- `8a84e91` [skip ci] worst-case mergeset benchmark `v2_max_mergeset_cost_benchmark`: mergeset 241 of the Simnet limit 248, up to 125 reds. Release, 40 rounds: merger validation 20.19 ms rule off vs 21.03 ms V2 (**+4.2%**); all 10,280 blocks 9.09 vs 9.33 ms. Raw: `/mnt/project-files/h2-v2/bench/release-max-mergeset-20261211.txt`.
- `f1d4cfe` [skip ci] **decision record** `docs/development/PHASE6_H2_V2_INTEGRATION_CANDIDATE_2026-12-11.md` (proven / not proven / owner decisions) + design doc update.
- `11cdaaa` restart residual from re-review 0a9eb0c fixed: at the "sink == imported pruning point" restart, a stored state is accepted only if every stored child body selecting the pruning point carries its commitment; otherwise the import is marked incomplete (re-fetched). Mutation check fails the new test.
- Local at 11cdaaa: `cargo test -p kaspa-consensus --lib` **251 passed, 0 failed, 7 ignored** (ignored: 3 historic V1 review pins on 74f449b, 2 manual benchmarks, 2 pre-existing). Daemon test passes locally (31.6 s).
- Patch backups: `/mnt/project-files/h2-v2/pending/`.

## Next tasks (priority order)
1. Read CI on the #178 head (Test Suite 50-80 min, includes the new daemon step); fix any failure at root cause.
2. Owner decisions in the decision record (MVP use, integration path, P2P message numbers 90/91).
3. Independent re-review of `c7ff06d` (re-derivation) and `11cdaaa` (restart check).
4. Side-branch state audit; multi-host run once the private Simnet MVP is up.

## Dependencies
- Stacked on PR #175 (pruning-point issuance carrier). M-7 (PR #176) unique reward-slot ownership is a prerequisite for issuance under finite emission; H-2 authenticates whatever the coinbase manager attributes and does not itself enforce the 90/10 → 90/8/2 split (review finding R-6).

## Owner approvals (verbatim summaries)
- 09:43 UTC: #178 stays draft, never merge/activate; keep the genesis-replay qualification cohort intact; no migration anchor or production consensus change without separate approval.
- 10:01 UTC: **approved** isolated Simnet V2 incremental state + mandatory commitments with: exact 29B conservation; reject missing/malformed/unsupported/forged/stale/incorrect; state from locally validated data only; correct across pruning/reorg/restart/DB recovery; tampered-record detection + recovery; bounded replay cost; red/non-DAA merges + real dev settlements; real fresh-pruned import with forged states and adversarial peers; documented honest-majority limits; independent non-author reviewer. Complete #178's current CI before stacking more integration.

## Unresolved owner decisions
- Whether the honest-majority limit for fresh pruned receivers is acceptable, or a stronger mechanism (e.g. accumulator proofs over full history) is required before any shared network.
- Whether V2 replaces V1 on #178 or stays a separate PR.
- Any shared-network or production activation (not approved).

## Acceptance criteria
All owner 10:01 requirements met with real-node tests; full kaspa-consensus suite and CI Test Suite green; independent V2 review with no open blocking findings; honest-majority limits documented.

## Prohibited
Merging #178 or any H-2 branch; activating outside Simnet; adding a kaspad flag; migration anchors; changing monetary rules, 29B cap, rewards or genesis; force-push or history rewrite; weakening/ignoring tests to get green; putting Phase 7 code here.

## Continuation prompt (copy-ready)
> You are continuing KASCADE assignment H-2 (historical issuance authentication, isolated Simnet only) in `DeepFriedBlockchains/KascadeNetwork`. Read `handoffs/2026-12-10/04_H2_ISSUANCE_AUTHENTICATION.md` on branch `docs/owner-decision-register-20261210` and follow it exactly. First check CI run 48529295961 (commit `b8f4235`, draft PR #178). If its Test Suite passed, fast-forward `claude/project-thread-33p76s` to the V2 commits on `claude/h2-v2-incremental-20261210` (no force-push) and let one CI run validate them; if it failed, fix the root cause without weakening assertions. Then work the "Next tasks" list in order, starting with the reviewer's pinned tests from `claude/project-thread-yj96zi` and a real P2P fresh-pruned IBD test with an adversarial syncer. Keep #178 a draft; never merge, never activate outside Simnet, never change monetary rules or the 29B cap, never force-push. Report exact commits, local test counts and CI run IDs; distinguish local results from CI.
