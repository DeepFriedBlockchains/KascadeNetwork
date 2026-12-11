# Phase 6 finite-emission correction (2026-12-10)

Status: implemented behind a disabled-by-default parameter. No network activates it.

## Problem

`CoinbaseManager::calc_block_subsidy` pays `curve_subsidy.max(tail_subsidy)`. The tail
(`TAIL_SUBSIDY_INITIAL_PER_SEC_SOMPI`, then `TAIL_SUBSIDY_FINAL_PER_SEC_SOMPI`) never ends,
so live supply is unbounded. This contradicts invariant 4 of `KASCADE-SPEC.md`: issuance is
capped at 29,000,000,000 KCADE. The live 5% dev fee (`ZKAS_DEV_FEE_PERMILLE`) also differs from
the section 5 reward split.

## What changed

- `Params::finite_emission: FiniteEmissionParams` holds `activation_daa_score`,
  `developer_destination` and `community_destination`. All three are `None` on Mainnet,
  Testnet-10, Devnet and Simnet (`FiniteEmissionParams::DISABLED`), and the field is not a CLI
  override.
- `consensus/src/processes/emission_candidate.rs` is now compiled in every build rather than
  only under `test`/`phase6-staging-preview`. Its schedule is unchanged: 21B KCADE primary over
  1,577,880,000 slots, then 8B KCADE tail over 3,944,700,000 slots, with zero subsidy after slot
  5,522,579,999.
- The new `consensus/src/processes/finite_emission.rs` holds pure integer functions:
  `reward_slot`, `reward_unit`, `scheduled_subsidy`, `reward_mode`, `split_subsidy`,
  `resolve_destinations`, `validate_config` and the `KrnRewardState` input.
- `CoinbaseManager` has a `finite_emission` field, set to `DISABLED` by `new()`. It can be
  changed only through `with_finite_emission()`, which `consensus/services.rs` calls with
  `params.finite_emission`.
- `calc_block_subsidy`, `expected_coinbase_transaction` and `attribute_settlement_claims` each
  branch only when `reward_slot(...)` is `Some`, that is, when the correction is active for the
  block's DAA score.

## Why default behaviour is unchanged

`reward_slot` returns `None` whenever `activation_daa_score` is `None`, and
`FiniteEmissionParams::is_active` is then `false`. When the correction is inactive:

- `calc_block_subsidy` reaches the original legacy body.
- `expected_coinbase_transaction` reaches the original legacy body.
- `attribute_settlement_claims` computes the same `accrual_active` value as before.
- `with_finite_emission(DISABLED)` validates nothing and stores `DISABLED`.

The test `finite_emission_default_params_yield_legacy_subsidy_on_every_network` checks the
default path on every network. For sample DAA scores, it compares the services-style manager
with a manager that never received the parameters and with an independent legacy formula. It
compares both the subsidy and the full expected coinbase transaction.

## Slot mapping (PENDING OWNER APPROVAL)

The mapping is `slot = daa_score - activation_daa_score` for blocks at or above activation, and
`reward unit = slot + 1`. The block's payload subsidy is `subsidy_kazmi(slot)`, and
`body_validation_in_context` checks the payload against it.

This is the simplest documented mapping, and it has known gaps:

- DAA scores are not unique reward ordinals. Parallel blocks can share a score and merges can
  skip scores (see `PHASE6_35_YEAR_EMISSION_CANDIDATE.md`, "Reward-slot ownership"). On a DAG,
  realised issuance therefore differs from the exact 29B sum. Duplicated scores can pay one slot
  twice. Because the schedule is nonincreasing, slightly overpaying early slots is possible, so
  this mapping does not by itself enforce the hard cap.
- The proposed fix is to assign slots to uniquely credited subsidy claims through the issuance
  checkpoint's `claim_count`. That fix is not implemented.
- Activation is intended only for a fresh KASCADE genesis. Any legacy issuance before
  activation is not deducted from the 29B budget. If the genesis block is at the activation
  score, it occupies slot 0, which is never paid.

## Reward split and rounding

`KASCADE-SPEC.md` section 5 is followed exactly. It agrees with the brief.

| Mode | Miner | Development | KRN | KCF |
| --- | --- | --- | --- | --- |
| Bootstrap (units 1–1,500; later while no KRN has qualified) | remainder | `floor(s*10/100)` | 0 | 0 |
| Standard, KRN eligible | remainder | `floor(s*2/100)` | `floor(s*8/100)` | 0 |
| Standard, zero eligible KRNs | remainder | `floor(s*2/100)` | 0 | `floor(s*8/100)` |

The arithmetic is u128 and integer-only, and the shares always sum to `s`. The mode is chosen
by the settling block's unit: units up to 1,500 are always Bootstrap. After that, the
`KrnRewardState` decides:

- `NoneRegistered` means Bootstrap.
- `AllOffline` means Standard with KCF.
- `Eligible(script)` means Standard with KRN.

`krn_reward_state_stub` always returns `NoneRegistered`, so the live gated path is 90/10.

### Spec nuance to confirm

The spec says Standard Mode is entered on the first eligible-KRN event and never reverts. The
enum therefore means "Standard Mode not yet entered" (`NoneRegistered`) and "Standard Mode
entered, zero eligible" (`AllOffline`). It does not mean "registered" in the brief's wider
sense. The future KRN state machine must keep this state sticky.

## Fail-closed destinations

No address is invented. `with_finite_emission` rejects an active configuration that lacks a
developer or community destination, and `services.rs` then panics at startup with "invalid
finite-emission configuration".

At block level, `resolve_destinations` returns `CoinbaseError::FiniteEmissionDestinationMissing`
for any missing destination the mode needs, including a KRN recipient when the mode is
`StandardKrn`. Current callers `unwrap()` that result, so the node halts rather than building or
accepting a coinbase.

A carried legacy `dev_accrued_parent` returns `FiniteEmissionLegacyAccrualCarried`. That balance
has no settlement rule under the new schedule.

## Mergeset, red-block and fee interactions

Under the gated path:

- Each rewarded source (a DAA blue, or a red in the DAA window) has its own payload subsidy
  split separately: floor per share, remainder to that source's miner. This mirrors how the
  legacy `dev_fee_cut` works per source.
- The mode comes from the settling (merging) block's unit and KRN state, not the source
  block's. A source mined at unit 1,500 but merged at unit 1,501 uses the settling block's mode.
  `BlockRewardData` does not carry the source's DAA score.
- Blue miner shares plus fees go to the blue's own script, one output per blue, as before.
- Red miner shares, red fees and non-DAA red fees go to the merging block's miner as one
  red-reward output, as before. The developer, KRN and KCF shares of a red source go to their
  destinations, not to the merging miner.
- Non-DAA reds pay fees only, with no subsidy split. Non-DAA blues are skipped, as before.
- Aggregated developer, KRN and community outputs are added in that order, after the red reward
  and only when non-zero.
- Nothing is deferred: `dev_accrued` is 0. `attribute_settlement_claims` treats accrual as
  inactive, so every claim has `paid == minted`, and `reconcile_settlement` conserves value.
- Fees stay 100% with miners.

## Tests

The following tests are run by the unconditional CI step "Run finite-emission correction and
35-year schedule regressions" and by the workspace run. None has been compiled or run locally.

- `emission_candidate_exhaustive_walk_conserves_budgets_and_never_increases` walks all
  5,522,580,000 slots with an oracle that does not use `floor_sum`. It checks that the primary
  total is exactly 21B×1e8 and the full total is exactly 29B×1e8. It checks that the subsidy
  never increases across every slot, including the join, that every slot after the final one
  pays zero, and that the oracle agrees with `subsidy_kazmi` at sampled slots. A C model of the
  same walk took about 10 seconds at `-O2`.
- `finite_emission_*` in `finite_emission.rs` cover:
  - split conservation in every mode for amounts 0 to 1,001, odd amounts, the schedule
    boundaries and `u64::MAX`;
  - the unit 1,500 to 1,501 boundary;
  - the stub;
  - the inert default;
  - every fail-closed case.
- `finite_emission_activated_coinbase_conserves_subsidy_and_pays_the_developer` uses a test-only
  Simnet copy. It checks the output layout, conservation, red and non-DAA handling, settlement
  reconciliation, no deferral, rejection of carried accrual, and the payload subsidy.

## Not done

- **KRN lifecycle and selection.** Collateral, qualification, the eligible set, the sticky
  Standard Mode state and the deterministic lottery (spec sections 8–9, `KRN_SELECTION_DESIGN.md`)
  are not built. Only the stub and the enum exist.
- **Activation.** No network sets `activation_daa_score`, and destinations have no values. The
  Treasury and KCF multisig addresses still need approval (spec section 26).
- **Unique slot ownership.** See the slot mapping section. It is required before the 29B cap
  holds on a real DAG.
- **Shielded coinbase.** On `shielded_coinbase` networks every coinbase output must be a 43-byte
  Orchard address (`coinbase_notes_from_outputs`). The spec's transparent Treasury and KCF
  addresses are incompatible with that path, which needs a decision.
- **Callers that assume the legacy layout.** Several callers assume the legacy dev-fee output
  layout:
  - mining's red-reward rewrite in `block_template/builder.rs`;
  - `Consensus::dev_fee_spk`;
  - the RPC block-reward lookup in `rpc/service`;
  - the `zkas-api` supply estimates.

  None of them is updated for the gated layout.
- **Accrual transition and legacy dev fee removal.** There is no transition from legacy dev-fee
  accrual, and the legacy dev fee constants are not removed.

## Open decisions

1. Slot ownership: the DAA-score mapping versus a unique claim ordinal.
2. Mode source: the settling block's unit versus the source block's unit.
3. Treasury and KCF destinations, and their form on shielded coinbase networks.
4. Activation score, which is expected to be genesis of a fresh chain.
5. The meaning of the KRN state, confirmed against the spec's sticky Standard Mode.
