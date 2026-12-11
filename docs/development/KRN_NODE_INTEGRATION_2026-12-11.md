# KRN node integration design (isolated, not activated)

Status: **DESIGN PROPOSAL.** Describes how the test-only bridge on
`duet/krn-reward-integration-20261211` would become node code. No activation, no network
change. Every item marked DECISION needs the owner before it is built.

## What exists now

- `processes::krn`: deterministic reference model (registry, events, PMT grace clock,
  eligibility, lottery). Compiled and tested in CI only through `#[cfg(test)]`.
- `processes::coinbase`: the gated ordinal coinbase asks for the KRN reward state of a
  settling block through `KrnSettlingContext { selected_parent, settled_unit, daa_score }`.
  Shipped builds have no provider and keep the fixed `NoneRegistered` source.
- `processes::krn_integration` (test-only): keeps a `ChainKrnState` per block and answers the
  coinbase from the selected parent's state. Fails closed when that state is missing.
- `consensus::krn_integration_dag_tests`: real GHOSTDAG, about 1,590 blocks, crosses unit
  1,500, reorg, forged payout. Per-destination conservation is exact.

## State rule (as implemented by the bridge)

For a chain block `C` with selected parent `P`:

1. `C`'s coinbase draws from the state after `P`: registry, Standard Mode flag, seed from `P`.
2. State after `C` = flag from that draw, plus `P`'s registry advanced to `C`'s clock
   (DAA score, past median time, clamped to the running maximum) with the KRN events `C`
   accepts applied in canonical order. `C` accepts the events carried by its mergeset, the
   same blocks whose transactions it accepts.

State is a function of the selected chain, so a reorg needs no undo log: the new chain's
blocks already carry their own states.

## Steps to node code

1. **Event format (DECISION R1).** Register (30,000 KCADE collateral outpoint, service key,
   versioned reward script), heartbeat (signed by the service key), unbond. Parsed and
   checked in transaction validation. The bridge's version-0 script is a placeholder.
2. **Rejected events (DECISION).** Either a block carrying an invalid KRN event is invalid,
   or the event is ignored (as the model does now). This changes miner incentives and DoS
   cost, so it needs a ruling.
3. **Collateral (DECISION).** Whether spending the collateral outpoint unbonds, forfeits, or
   is forbidden while bonded.
4. **Store.** A `KrnStateStore` keyed by block hash, written by the virtual processor when a
   chain block's UTXO state is computed (where acceptance data already exists). Store a diff
   per block plus periodic snapshots to bound space; the model's versioned `encode` /
   `decode` is the snapshot format candidate.
5. **Coinbase.** Replace the provider with a read of the selected parent's stored state.
   Template building reads the sink's state. Missing state stays a hard error.
6. **Pruning and IBD (DECISION).** A syncing node must obtain the KRN state at the pruning
   point. Either commit a registry hash in the header or coinbase payload, or rebuild it
   from history kept for this purpose. Without a commitment the state cannot be verified on
   fast sync.
7. **Seed (DECISION K-7 / E1).** Domain-separated hash of agreed block entropy. The test
   showed that using raw header bytes is fragile.
8. **KRN id hash.** Replace the FNV placeholder with a domain-separated cryptographic hash.
9. **Intra-block order (DECISION).** The model sorts events canonically
   (register, heartbeat, unbond; then id). Consensus must fix one order.
10. **Winner frequency (decided 2026-12-11).** One winner per settling block, as built.
    KRN timing is also decided: see `KRN_TIMING_CLARIFICATION_2026-12-11.md`.
11. **Activation.** Behind `FiniteEmissionParams` and a separate KRN activation, on an
    isolated network identity only. Shipped networks stay `DISABLED`.

## Cost notes

Eligible-set construction sorts at most 300 ids per chain block. The registry is bounded by
the number of bonded KRNs; diff storage per block is proportional to the events accepted.
