# Isolated unified Simnet candidate (2026-12-11)

TEST ONLY. Simnet only. Not activated on any shared network, not merged, not released.

Branch: `duet/krn-unified-simnet-candidate-20261211`. Build feature: `kaspad/unified-simnet-candidate`.

## What it combines

| Part | Source | State in the candidate node |
| --- | --- | --- |
| Approved monetary policy: 29B cap, 90/10 Bootstrap for units 1..=1,500, then 90/8/2 | finite emission (#173 lineage) | On from genesis |
| Reward slot rule M-7 (mergeset-blue ordinal) | #176 lineage | On, base 0 |
| H-2 V2 issuance authentication (mandatory incremental issuance state in every coinbase, P2P import for pruned nodes) | #178 @ 86c02a7 | On |
| KRN state machine, one winner per settling block, 24 h / 72 h concurrent timing | #182 / #183, `duet/krn-reward-integration-20261211` | In consensus code and `kcade-krn-demo`; no registration path in the node (see below) |
| Simnet package launchers | `duet/simnet-windows-launchers-20261211` @ 27fbe5c | Merged |

## How to run a candidate node

The node refuses to start unless both reward destinations are given as Simnet addresses. Nothing
is defaulted: the operator chooses them (for a private test, two disposable test-wallet addresses).

```
kaspad --simnet --unified-simnet-candidate \
  --candidate-developer-address=<simnet address> \
  --candidate-community-address=<simnet address> \
  [the package's usual Simnet arguments]
```

Refused: the switch off Simnet, a missing or non-Simnet address, the same address twice, and the
address flags without the switch. `--inspect-network-profile` reports a `unified_simnet_candidate`
object (finite emission active, slot rule, H-2 V2 mandatory, KRN registration unavailable) so a
package can check what it ships.

Build it in its own cargo command or with the feature on the `kaspad` package only:

```
cargo build --locked --release -p kaspad --bin kaspad --features "kaspa-addresses/kascade-address-identity kaspad/unified-simnet-candidate"
```

A candidate node follows different reward rules from a plain Simnet node. They cannot share a
chain: a plain node does not follow a candidate node (checked by the integration test).

## KRNs in the node

The KRN registration transaction format (R1) and the collateral locking rule are not decided, so
the node has no way to register a KRN. With no qualified KRN, the approved rules keep the 90/10
split after unit 1,500 ("Bootstrap continues") and the Community Fund receives nothing. The KRN
lifecycle and the 8 % draw run on the real consensus engine in `kcade-krn-demo`
(`KRN_OPERATOR_GUIDE_2026-12-11.md`) and in the consensus DAG tests, including with H-2 V2 on.

Turning KRNs on in the node needs, from the owner: R1 and collateral locking, the refused-event
rule, the per-block KRN state store and its IBD commitment, and the lottery seed.

## Evidence

- `kaspad` unit tests `unified_candidate_*`: switch off by default, fail-closed refusals, schedule
  set from genesis.
- Integration test `daemon_unified_simnet_candidate_issues_the_schedule_and_syncs`
  (`kaspa-testing-integration`, feature `unified-simnet-candidate`), passed locally on
  2026-12-11 in 171 s (release build):
  - an archival candidate node mined 1,540 blocks past the 1,500-unit Bootstrap; circulating
    supply equals `cumulative_kazmi(sink blue score - 1)` exactly; miner + developer balances
    equal it; the developer share is 10 %; the Community Fund received nothing;
  - a fresh candidate node completed IBD with headers proof (pruning point off genesis, H-2 V2
    issuance state imported over P2P) and reports the same supply;
  - a plain Simnet node refused the candidate chain ("wrong coinbase subsidy").
  The test mines at the 100 ms target rate. Mined much faster with PoW skipped, the small
  test-window params drove the difficulty past the work bound and the node's virtual processor
  panicked ("Work should not exceed 2**192") after about 800 blocks. That behaviour is inherited
  and not specific to the candidate, but a node panic is worth a look before any shared network.
- Observed once in the same run, not investigated: the fresh receiver logged that a shielded
  history backfill chunk was refused (peer claimed chain index 1300 at DAA score 1299). IBD and
  validation completed.
- Consensus: `krn_integration_h2_v2_issuance_state_matches_ordinal_krn_rewards` and the KRN suite.

## Network identity

The candidate uses the Simnet profile on this branch. When the network identity thread's shared
KASCADE profile is qualified, merge it into this branch and re-run the integration test above.
