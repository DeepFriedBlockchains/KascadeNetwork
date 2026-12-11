# JSON DAG fixtures (KASCADE)

These three fixtures replace the upstream Kaspa "goref" DAGs, which current KASCADE consensus rejects. Those DAGs failed on block difficulty and on a coinbase payload that was too short for the script public key.

They were regenerated on December 11, 2026 with `simpa`, the in-repo simulator, on DEVNET params, as the owner decided. Each one has the same shape as the upstream fixture it replaces:

| Fixture | Command |
|---|---|
| `goref_custom_pruning_depth` | `simpa --test-pruning -n 5000 -t 1 --retention-period-days 1000 --blocks-json-gz-output-path <out>` |
| `goref-notx-5000-blocks` | `simpa -n 5000 -t 0 --retention-period-days 1000 --blocks-json-gz-output-path <out>` |
| `goref-1060-tx-265-blocks` | `simpa -n 265 -t 4 --retention-period-days 1000 --blocks-json-gz-output-path <out>` |

`--retention-period-days 1000` makes the export start at genesis, which `json_test` expects as the first block.

Simulation is randomized, so a rerun gives a different DAG with the same shape.

## Checking a fixture without the consensus code

`compare_fixture_shape.py` reads only the JSON, not the Rust consensus code. It checks that each fixture:
- starts at a genesis block;
- is in topological order;
- has unique hashes;
- has blue scores that increase and DAA scores that never decrease from parent to child;
- satisfies the shielded anchor invariant.

It also prints shape statistics next to the upstream original, which is in git history before this change:

```
python3 compare_fixture_shape.py custom=<upstream.gz>=goref_custom_pruning_depth/blocks.json.gz
```

Results on December 11, 2026 (upstream → KASCADE):

| Fixture | Blocks | Transactions | Mean parents | Max parents | Multi-parent share |
|---|---|---|---|---|---|
| custom | 5,001 → 5,001 | 4,790 → 4,793 | 3.01 → 2.98 | 9 → 9 | 0.865 → 0.864 |
| notx | 5,001 → 5,001 | 0 → 0 | 2.96 → 3.03 | 8 → 10 | 0.847 → 0.865 |
| txsmall | 266 → 266 | 224 → 206 | 2.77 → 2.78 | 7 → 7 | 0.808 → 0.808 |

No structural errors were found.

## What the tests check

The tests replay every block through consensus. Each block must validate, and its header must re-hash to the recorded hash. The blocks are produced by KASCADE's own consensus, so this is a regression and replay check. It is not an independent oracle for the DAA or coinbase rules: those rules have their own unit tests. The shape script above is the independent part.
