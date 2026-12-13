use kaspa_consensus_core::{
    BlockHashMap, BlockHashSet,
    coinbase::*,
    config::params::{FiniteEmissionParams, ForkActivation, ForkedParam, RewardSlotRule},
    errors::coinbase::{CoinbaseError, CoinbaseResult},
    issuance_checkpoint::{DeveloperPayoutRelease, IssuanceCheckpoint, IssuanceClaim},
    subnets,
    tx::{ScriptPublicKey, ScriptVec, Transaction, TransactionOutput},
};
use kaspa_hashes::Hash;
use std::{convert::TryInto, sync::Arc};

use crate::{
    constants,
    model::stores::ghostdag::GhostdagData,
    processes::finite_emission::{
        KrnRewardState, RewardMode, RewardSplit, krn_reward_state_stub, resolve_destinations, reward_mode, reward_slot, reward_unit,
        scheduled_subsidy, split_subsidy, validate_config,
    },
    processes::reward_accounting::{effective_mergeset_rewards, mergeset_blue_slots, payload_subsidy},
};

/// What the KRN reward state of one settling chain block may depend on (owner direction
/// 2026-12-11: one eligible KRN lottery winner per qualifying reward block, implemented as one
/// draw per settling chain block). The registry snapshot, the Standard Mode flag and the lottery
/// entropy are all read at the selected parent, so the state is a function of the selected
/// chain alone and follows every reorganization.
///
/// ISOLATED AND NOT ACTIVATED: no shipped configuration attaches a provider, and the ordinal
/// builder that consults it runs only behind the disabled finite-emission gate.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct KrnSettlingContext {
    /// Selected parent of the settling block.
    pub selected_parent: Hash,
    /// Highest reward unit the block settles (0 when it settles none).
    pub settled_unit: u64,
    /// DAA score of the settling block.
    pub daa_score: u64,
}

/// Source of the KRN reward state for a settling block. Fails closed: an unavailable registry
/// snapshot is an error, never a silent fallback to the 90/10 split.
pub type KrnStateProvider = Arc<dyn Fn(&KrnSettlingContext) -> CoinbaseResult<KrnRewardState> + Send + Sync>;

/// Issuance amounts reconciled against the existing coinbase builder.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CoinbaseSettlement {
    /// Distinct eligible reward sources, including zero-subsidy sources.
    pub new_reward_claims: u64,
    pub new_subsidy: u64,
    pub paid_subsidy: u64,
    pub recycled_fees: u64,
    pub deferred_before: u64,
    pub deferred_after: u64,
}

/// The locally validated block context that owns a batch of claims.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CoinbaseClaimContext {
    pub settlement_block: Hash,
    pub selected_index: u64,
    pub daa_score: u64,
    pub deferred_before: u64,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CoinbaseClaimBatch {
    pub settlement: CoinbaseSettlement,
    pub claims: Vec<IssuanceClaim>,
    /// Developer balance paid in this block, kept separate from source claims.
    pub deferred_payout: Option<DeveloperPayoutRelease>,
}

impl CoinbaseSettlement {
    /// Compare cumulative claim count and accounting with the settled block.
    /// The selected path, claim root, cap and independent digest require
    /// separate verification by checkpoint derivation and promotion.
    pub fn matches_checkpoint_transition(&self, previous: &IssuanceCheckpoint, next: &IssuanceCheckpoint) -> bool {
        previous.network_id == next.network_id
            && previous.claim_count.checked_add(self.new_reward_claims) == Some(next.claim_count)
            && previous.deferred == self.deferred_before
            && next.deferred == self.deferred_after
            && previous.paid.checked_add(previous.deferred) == Some(previous.minted)
            && previous.minted.checked_add(self.new_subsidy) == Some(next.minted)
            && previous.paid.checked_add(self.paid_subsidy) == Some(next.paid)
            && next.paid.checked_add(next.deferred) == Some(next.minted)
    }
}

const LENGTH_OF_BLUE_SCORE: usize = size_of::<u64>();
const LENGTH_OF_SUBSIDY: usize = size_of::<u64>();
const LENGTH_OF_SHIELDED_COMMITMENT: usize = 32;
const LENGTH_OF_SCRIPT_PUB_KEY_VERSION: usize = size_of::<u16>();
const LENGTH_OF_SCRIPT_PUB_KEY_LENGTH: usize = size_of::<u8>();

const MIN_PAYLOAD_LENGTH: usize = LENGTH_OF_BLUE_SCORE
    + LENGTH_OF_SUBSIDY
    + LENGTH_OF_SHIELDED_COMMITMENT
    + LENGTH_OF_SCRIPT_PUB_KEY_VERSION
    + LENGTH_OF_SCRIPT_PUB_KEY_LENGTH;

// We define a year as 365.25 days and a month as 365.25 / 12 = 30.4375
// SECONDS_PER_MONTH = 30.4375 * 24 * 60 * 60
const SECONDS_PER_MONTH: u64 = 2629800;

// ZKas monetary policy: the block subsidy follows the shape of Kaspa's `SUBSIDY_BY_MONTH_TABLE`
// but with two ZKas-specific transforms:
//   1. It halves every 3 months instead of every 12. Kaspa's table encodes a smooth decay with
//      `LEGACY_MONTHS_PER_HALVING` (=12) monthly steps per halving; we traverse it
//      `LEGACY_MONTHS_PER_HALVING / SUBSIDY_HALVING_INTERVAL_MONTHS` = 4× faster so a full halving
//      takes 3 months.
//   2. Every table value is scaled by `REWARD_SCALE_NUM / REWARD_SCALE_DEN` (then divided by BPS),
//      setting the initial reward to 60 FC/s per-second-equivalent (44 FC × 3/22 = 6 FC/block at
//      10 BPS): at the live 1 BPS rate this is 60 FC/block; at 10 BPS it would be 6 FC/block.
// Once the curve decays below the tail floor, a two-step tail subsidy is paid forever: the curve
// crosses the tail rate around month 10, so `TAIL_SUBSIDY_INITIAL_PER_SEC_SOMPI` (6 FC/s) is paid up
// to real month `TAIL_STEP_DOWN_MONTH` (=24), after which it steps down to
// `TAIL_SUBSIDY_FINAL_PER_SEC_SOMPI` (0.6 FC/s) and that floor is paid forever. See the tail-constant
// docs below.
const SUBSIDY_HALVING_INTERVAL_MONTHS: u64 = 3;
// The number of monthly table steps that constitute one halving in Kaspa's original table.
const LEGACY_MONTHS_PER_HALVING: u64 = 12;

// ZKas reward scale (see monetary-policy note above): each Kaspa table value is multiplied by
// REWARD_SCALE_NUM/REWARD_SCALE_DEN before the BPS division. 3/22 sets the initial 10-BPS subsidy to
// 6 FC/block (44 FC × 3/22).
const REWARD_SCALE_NUM: u64 = 3;
const REWARD_SCALE_DEN: u64 = 22;

// Convert a raw Kaspa 1-BPS monthly-table value into the ZKas per-block subsidy for `bps`:
// apply the reward scale, then divide by BPS. u128 intermediate avoids overflow.
#[inline]
fn scaled_subsidy(table_value: u64, bps: u64) -> u64 {
    ((table_value.div_ceil(bps) as u128) * REWARD_SCALE_NUM as u128 / REWARD_SCALE_DEN as u128) as u64
}

// Two-step perpetual tail emission (ZKas): once the deflationary curve decays below the tail
// floor, every rewarded block keeps paying a fixed tail subsidy forever, funding long-term miner
// security after the main emission curve is effectively exhausted. The tail steps down once.
//
// The tail is defined as an absolute per-SECOND emission rate and divided by BPS to obtain the
// per-rewarded-block amount (mirroring how `scaled_subsidy` divides the curve by BPS). This makes
// the wall-clock tail invariant to the network's BPS: at 10 BPS the per-block tail is 0.6/0.06 FC,
// at 1 BPS it is 6/0.6 FC — 6 FC/s and 0.6 FC/s either way.
//   * `TAIL_SUBSIDY_INITIAL_PER_SEC_SOMPI` = 6 FC/s, paid until real month `TAIL_STEP_DOWN_MONTH`.
//     The curve crosses this floor around month 10, so it governs the reward ≈month 10..24.
//     6 FC/s ≈ 189M FC/year.
//   * `TAIL_SUBSIDY_FINAL_PER_SEC_SOMPI`   = 0.6 FC/s, paid forever from month `TAIL_STEP_DOWN_MONTH`.
//     0.6 FC/s ≈ 18.9M FC/year (the perpetual long-run inflation floor) — ~2.2% at tail onset
//     (~yr 2), decaying toward ~1% over decades as supply grows.
const TAIL_SUBSIDY_INITIAL_PER_SEC_SOMPI: u64 = 600_000_000;
const TAIL_SUBSIDY_FINAL_PER_SEC_SOMPI: u64 = 60_000_000;
// Real (calendar) month at which the tail steps down from the initial floor to the final floor.
const TAIL_STEP_DOWN_MONTH: u64 = 24;

pub const SUBSIDY_BY_MONTH_TABLE_SIZE: usize = 426;
pub type SubsidyByMonthTable = [u64; SUBSIDY_BY_MONTH_TABLE_SIZE];

#[derive(Clone)]
pub struct CoinbaseManager {
    coinbase_payload_script_public_key_max_len: u8,
    max_coinbase_payload_len: usize,
    deflationary_phase_daa_score: u64,
    pre_deflationary_phase_base_subsidy: u64,
    bps_history: ForkedParam<u64>,
    toccata_activation: ForkActivation,

    /// ZKas dev fee: permille (of subsidy) diverted to `dev_fee_recipient`. 0 disables.
    dev_fee_permille: u64,
    /// ZKas dev fee recipient: raw 43-byte Orchard address. None disables the dev fee.
    dev_fee_recipient: Option<[u8; 43]>,
    /// DAA score at which the dev fee stops being minted every block and starts accruing.
    dev_fee_accrual_activation: ForkActivation,
    /// DAA-score interval between dev-fee payouts once accrual is active.
    dev_fee_payout_interval: u64,

    /// Disabled-by-default finite-emission correction. `DISABLED` unless attached with
    /// [`CoinbaseManager::with_finite_emission`]; while inactive every legacy path is unchanged.
    finite_emission: FiniteEmissionParams,
    /// KRN reward state per reward unit. Always [`krn_reward_state_stub`] outside tests: no KRN
    /// lifecycle exists yet, so the gated path pays 90/10.
    krn_state_source: fn(u64) -> KrnRewardState,
    /// Settling-block KRN state for the ordinal builder. `None` everywhere outside tests, in
    /// which case `krn_state_source` (the `NoneRegistered` stub) is used.
    krn_settling_provider: Option<KrnStateProvider>,

    /// Precomputed subsidy by month tables (for before and after the Crescendo hardfork)
    subsidy_by_month_table_before: SubsidyByMonthTable,
    subsidy_by_month_table_after: SubsidyByMonthTable,

    /// The crescendo activation DAA score where BPS increased from 1 to 10.
    /// This score is required here long-term (and not only for the actual forking), in
    /// order to correctly determine the subsidy month from the live DAA score of the network   
    crescendo_activation_daa_score: u64,
}

/// Struct used to streamline payload parsing
struct PayloadParser<'a> {
    remaining: &'a [u8], // The unparsed remainder
}

impl<'a> PayloadParser<'a> {
    fn new(data: &'a [u8]) -> Self {
        Self { remaining: data }
    }

    /// Returns a slice with the first `n` bytes of `remaining`, while setting `remaining` to the remaining part
    fn take(&mut self, n: usize) -> &[u8] {
        let (segment, remaining) = self.remaining.split_at(n);
        self.remaining = remaining;
        segment
    }
}

impl CoinbaseManager {
    pub fn new(
        coinbase_payload_script_public_key_max_len: u8,
        max_coinbase_payload_len: usize,
        deflationary_phase_daa_score: u64,
        pre_deflationary_phase_base_subsidy: u64,
        bps_history: ForkedParam<u64>,
        toccata_activation: ForkActivation,
        dev_fee_permille: u64,
        dev_fee_recipient: Option<[u8; 43]>,
        dev_fee_accrual_activation: ForkActivation,
        dev_fee_payout_interval: u64,
    ) -> Self {
        // Precomputed subsidy by month table for the actual block per second rate.
        // Values are rounded up per BPS (keeping the same number of rewarding months as the original
        // 1 BPS table) and then scaled by the ZKas reward scale (see `scaled_subsidy`).
        let subsidy_by_month_table_before: SubsidyByMonthTable =
            core::array::from_fn(|i| scaled_subsidy(SUBSIDY_BY_MONTH_TABLE[i], bps_history.before()));
        let subsidy_by_month_table_after: SubsidyByMonthTable =
            core::array::from_fn(|i| scaled_subsidy(SUBSIDY_BY_MONTH_TABLE[i], bps_history.after()));
        Self {
            coinbase_payload_script_public_key_max_len,
            max_coinbase_payload_len,
            deflationary_phase_daa_score,
            pre_deflationary_phase_base_subsidy,
            bps_history,
            toccata_activation,
            dev_fee_permille,
            dev_fee_recipient,
            dev_fee_accrual_activation,
            // A zero interval would make every block a payout block (x % 0 panics, and
            // "always pay" is the pre-fork behaviour anyway); clamp so a misconfigured
            // network degrades to the old shape instead of dividing by zero.
            dev_fee_payout_interval: dev_fee_payout_interval.max(1),
            finite_emission: FiniteEmissionParams::DISABLED,
            krn_state_source: krn_reward_state_stub,
            krn_settling_provider: None,
            subsidy_by_month_table_before,
            subsidy_by_month_table_after,
            crescendo_activation_daa_score: bps_history.activation().daa_score(),
        }
    }

    /// Attach the finite-emission correction from `Params::finite_emission`. A disabled
    /// configuration leaves the manager byte-for-byte equivalent to one built by `new`.
    /// An active configuration without its fixed destinations is rejected (fail closed).
    pub fn with_finite_emission(mut self, finite_emission: FiniteEmissionParams) -> CoinbaseResult<Self> {
        validate_config(&finite_emission)?;
        self.finite_emission = finite_emission;
        Ok(self)
    }

    /// Test-only: inject KRN reward states so the 90/8/2 KRN and KCF paths can be exercised.
    #[cfg(test)]
    pub(crate) fn with_krn_state_source(mut self, source: fn(u64) -> KrnRewardState) -> Self {
        self.krn_state_source = source;
        self
    }

    /// Test-only: attach a settling-block KRN state provider (KRN registry integration tests and
    /// the `krn-demo` binary; never a shipped build).
    #[cfg(any(test, feature = "krn-demo"))]
    pub(crate) fn with_krn_settling_provider(mut self, provider: KrnStateProvider) -> Self {
        self.krn_settling_provider = Some(provider);
        self
    }

    /// KRN reward state of one settling block under the ordinal rule.
    fn settling_krn_state(&self, context: &KrnSettlingContext) -> CoinbaseResult<KrnRewardState> {
        match &self.krn_settling_provider {
            Some(provider) => provider(context),
            None => Ok((self.krn_state_source)(context.settled_unit)),
        }
    }

    /// Activation base of the mergeset-blue ordinal rule, when that rule governs `daa_score`.
    fn ordinal_base(&self, daa_score: u64) -> Option<u64> {
        match self.finite_emission.slot_rule {
            RewardSlotRule::MergesetBlueOrdinal { base_blue_score } if self.finite_emission.is_active(daa_score) => {
                Some(base_blue_score)
            }
            _ => None,
        }
    }

    /// Subsidy a block must declare in its coinbase payload. Equal to
    /// [`Self::calc_block_subsidy`] unless the (inactive everywhere) ordinal rule governs the
    /// block, in which case it is the subsidy of ordinal `blue_score` (informational only).
    pub fn calc_payload_subsidy(&self, daa_score: u64, blue_score: u64) -> u64 {
        match self.ordinal_base(daa_score) {
            Some(base) => payload_subsidy(base, blue_score),
            None => self.calc_block_subsidy(daa_score),
        }
    }

    /// The dev fee skimmed from a single rewarded block's `subsidy` (permille of subsidy,
    /// rounded down). `0` when the dev fee is disabled (`None` recipient or `0` permille).
    #[inline]
    fn dev_fee_cut(&self, subsidy: u64) -> u64 {
        if self.dev_fee_recipient.is_some() && self.dev_fee_permille > 0 {
            ((subsidy as u128 * self.dev_fee_permille as u128) / 1000) as u64
        } else {
            0
        }
    }

    #[cfg(test)]
    #[inline]
    pub fn bps(&self) -> ForkedParam<u64> {
        self.bps_history
    }

    /// Does a block with `daa_score` pay out the accrued dev fee, given its selected
    /// parent's `parent_daa_score`?
    ///
    /// The test is "crossed a multiple of the interval", not "is a multiple of it":
    /// on a DAG the score advances by the number of blocks merged, so it routinely
    /// steps over the boundary rather than landing on it. Comparing interval indices
    /// makes the rule exact for any step size, and it is judged per block against its
    /// own parent, so every node reaches the same answer for the same block.
    #[inline]
    fn is_dev_fee_payout(&self, parent_daa_score: u64, daa_score: u64) -> bool {
        daa_score / self.dev_fee_payout_interval > parent_daa_score / self.dev_fee_payout_interval
    }

    /// Build the expected coinbase for a block.
    ///
    /// `parent_daa_score` / `dev_accrued_parent` describe the block's **selected
    /// parent** and are only consulted once dev-fee accrual has activated; before
    /// that the output is byte-identical to the pre-fork shape regardless of what
    /// they contain.
    pub fn expected_coinbase_transaction<T: AsRef<[u8]>>(
        &self,
        daa_score: u64,
        miner_data: MinerData<T>,
        ghostdag_data: &GhostdagData,
        mergeset_rewards: &BlockHashMap<BlockRewardData>,
        mergeset_non_daa: &BlockHashSet,
        shielded_commitment: [u8; 32],
        parent_daa_score: u64,
        dev_accrued_parent: u64,
    ) -> CoinbaseResult<CoinbaseTransactionTemplate> {
        // Disabled-by-default finite-emission path. `reward_slot` is `None` on every network,
        // so the legacy construction below is reached unchanged.
        if let Some(base) = self.ordinal_base(daa_score) {
            return self.expected_ordinal_coinbase(
                base,
                daa_score,
                miner_data,
                ghostdag_data,
                mergeset_rewards,
                mergeset_non_daa,
                shielded_commitment,
                dev_accrued_parent,
            );
        }
        if let Some(slot) = reward_slot(&self.finite_emission, daa_score) {
            return self.expected_finite_emission_coinbase(
                slot,
                daa_score,
                miner_data,
                ghostdag_data,
                mergeset_rewards,
                mergeset_non_daa,
                shielded_commitment,
                dev_accrued_parent,
            );
        }

        let mut outputs = Vec::with_capacity(ghostdag_data.mergeset_blues.len() + 1); // + 1 for possible red reward

        // ZKas dev fee: skim `dev_fee_permille` of each rewarded block's subsidy (fees are
        // never skimmed) and accumulate it into a single extra output paid to the dev fund
        // (appended last). Value is conserved — the miner reward is reduced by exactly the
        // skimmed amount — so emission accounting is unchanged.
        let mut dev_fee_accum = 0u64;

        // Add an output for each mergeset blue block (∩ DAA window), paying to the script reported by the block.
        // Note that combinatorically it is nearly impossible for a blue block to be non-DAA
        for blue in ghostdag_data.mergeset_blues.iter().filter(|h| !mergeset_non_daa.contains(h)) {
            let reward_data = mergeset_rewards.get(blue).unwrap();
            let dev_cut = self.dev_fee_cut(reward_data.subsidy);
            dev_fee_accum += dev_cut;
            let miner_reward = (reward_data.subsidy - dev_cut) + reward_data.total_fees;
            if miner_reward > 0 {
                outputs.push(TransactionOutput::new(miner_reward, reward_data.script_public_key.clone()));
            }
        }

        // Collect all rewards from mergeset reds ∩ DAA window and create a
        // single output rewarding all to the current block (the "merging" block)
        let mut red_reward = 0u64;

        for red in ghostdag_data.mergeset_reds.iter() {
            let reward_data = mergeset_rewards.get(red).unwrap();
            if mergeset_non_daa.contains(red) {
                red_reward += reward_data.total_fees;
            } else {
                let dev_cut = self.dev_fee_cut(reward_data.subsidy);
                dev_fee_accum += dev_cut;
                red_reward += (reward_data.subsidy - dev_cut) + reward_data.total_fees;
            }
        }

        if red_reward > 0 {
            outputs.push(TransactionOutput::new(red_reward, miner_data.script_public_key.clone()));
        }

        // Dev fee. Pre-accrual: every block mints its own cut as a final coinbase output
        // to the dev-fund Orchard recipient (build_coinbase_mint turns it into a coinbase
        // note; ordering is deterministic because it is always the last output).
        //
        // Post-accrual: the cut is added to what the selected parent carried and the whole
        // balance is paid as ONE note on payout blocks only. Value is conserved either way
        // — the same sompi are paid, just batched — but on a non-payout block nothing is
        // minted, so cumulative supply lags by at most one interval of dev fee.
        let accrual_active = self.dev_fee_accrual_activation.is_active(daa_score);
        let dev_accrued_after = if accrual_active { dev_accrued_parent.saturating_add(dev_fee_accum) } else { 0 };
        let (dev_fee_paid, dev_accrued_after) = if !accrual_active {
            (dev_fee_accum, 0)
        } else if self.is_dev_fee_payout(parent_daa_score, daa_score) {
            (dev_accrued_after, 0)
        } else {
            (0, dev_accrued_after)
        };
        if let Some(recipient) = self.dev_fee_recipient
            && dev_fee_paid > 0
        {
            let dev_spk = ScriptPublicKey::new(0, ScriptVec::from_slice(&recipient));
            outputs.push(TransactionOutput::new(dev_fee_paid, dev_spk));
        }

        // Build the current block's payload
        let subsidy = self.calc_block_subsidy(daa_score);
        let payload = self.serialize_coinbase_payload(&CoinbaseData {
            blue_score: ghostdag_data.blue_score,
            subsidy,
            shielded_commitment,
            miner_data,
        })?;

        let tx_version =
            if self.toccata_activation.is_active(daa_score) { constants::TX_VERSION_TOCCATA } else { constants::TX_VERSION };

        Ok(CoinbaseTransactionTemplate {
            tx: Transaction::new(tx_version, vec![], outputs, 0, subnets::SUBNETWORK_ID_COINBASE, 0, payload),
            has_red_reward: red_reward > 0,
            dev_accrued: dev_accrued_after,
        })
    }

    /// Expected coinbase under the finite-emission correction (inactive on every network).
    ///
    /// Each rewarded source's subsidy is split by the settling block's reward mode: non-miner
    /// shares are floored and the miner keeps the remainder. Miner shares and fees follow the
    /// legacy layout (one output per DAA blue, then one red reward to this block's miner);
    /// aggregated development, KRN and community outputs follow in that order. Nothing is
    /// deferred, so the template carries no dev accrual.
    fn expected_finite_emission_coinbase<T: AsRef<[u8]>>(
        &self,
        slot: u64,
        daa_score: u64,
        miner_data: MinerData<T>,
        ghostdag_data: &GhostdagData,
        mergeset_rewards: &BlockHashMap<BlockRewardData>,
        mergeset_non_daa: &BlockHashSet,
        shielded_commitment: [u8; 32],
        dev_accrued_parent: u64,
    ) -> CoinbaseResult<CoinbaseTransactionTemplate> {
        // A legacy accrued dev-fee balance has no settlement rule under this schedule.
        if dev_accrued_parent != 0 {
            return Err(CoinbaseError::FiniteEmissionLegacyAccrualCarried(dev_accrued_parent));
        }
        let unit = reward_unit(slot);
        let krn_state = (self.krn_state_source)(unit);
        let mode = reward_mode(unit, &krn_state);
        let destinations = resolve_destinations(&self.finite_emission, mode, &krn_state)?;

        let mut outputs = Vec::with_capacity(ghostdag_data.mergeset_blues.len() + 4);
        let mut shares = RewardSplit::default();

        for blue in ghostdag_data.mergeset_blues.iter().filter(|h| !mergeset_non_daa.contains(h)) {
            let reward_data = mergeset_rewards.get(blue).unwrap();
            let split = split_subsidy(reward_data.subsidy, mode);
            shares.developer += split.developer;
            shares.krn += split.krn;
            shares.community += split.community;
            let miner_reward = split.miner + reward_data.total_fees;
            if miner_reward > 0 {
                outputs.push(TransactionOutput::new(miner_reward, reward_data.script_public_key.clone()));
            }
        }

        let mut red_reward = 0u64;
        for red in ghostdag_data.mergeset_reds.iter() {
            let reward_data = mergeset_rewards.get(red).unwrap();
            if mergeset_non_daa.contains(red) {
                red_reward += reward_data.total_fees;
            } else {
                let split = split_subsidy(reward_data.subsidy, mode);
                shares.developer += split.developer;
                shares.krn += split.krn;
                shares.community += split.community;
                red_reward += split.miner + reward_data.total_fees;
            }
        }
        if red_reward > 0 {
            outputs.push(TransactionOutput::new(red_reward, miner_data.script_public_key.clone()));
        }

        for (amount, destination, name) in [
            (shares.developer, Some(&destinations.developer), "developer"),
            (shares.krn, destinations.krn.as_ref(), "KRN"),
            (shares.community, destinations.community.as_ref(), "community"),
        ] {
            if amount > 0 {
                let script = destination.ok_or(CoinbaseError::FiniteEmissionDestinationMissing(name))?;
                outputs.push(TransactionOutput::new(amount, script.clone()));
            }
        }

        let subsidy = scheduled_subsidy(slot);
        let payload = self.serialize_coinbase_payload(&CoinbaseData {
            blue_score: ghostdag_data.blue_score,
            subsidy,
            shielded_commitment,
            miner_data,
        })?;

        let tx_version =
            if self.toccata_activation.is_active(daa_score) { constants::TX_VERSION_TOCCATA } else { constants::TX_VERSION };

        Ok(CoinbaseTransactionTemplate {
            tx: Transaction::new(tx_version, vec![], outputs, 0, subnets::SUBNETWORK_ID_COINBASE, 0, payload),
            has_red_reward: red_reward > 0,
            dev_accrued: 0,
        })
    }

    /// Expected coinbase under the mergeset-blue ordinal slot rule (M-7; inactive everywhere).
    /// See `processes/reward_accounting.rs`.
    ///
    /// * Each DAA blue is paid the subsidy of its own ordinal slot. Units `1..=1500` are always
    ///   Bootstrap (90/10). Past that, the mode comes from ONE KRN reward state evaluated for this
    ///   settling block at the highest unit it settles, so a coinbase has at most one KRN or KCF
    ///   output ("one eligible KRN selected per block", K-1). Owner decision 2026-12-11: one
    ///   KRN lottery winner per settling block (approved for isolated implementation only).
    /// * Each blue's miner share plus its fees go to its own script (legacy layout).
    /// * Reds mint nothing; all red fees go to this block's miner as one red-reward output.
    /// * Then one developer output and one KRN or community output, each only when non-zero.
    ///   With `ghostdag_k + 1` blues and a red reward that is `ghostdag_k + 4` outputs, which the
    ///   in-isolation bound allows only when the finite-emission gate is configured.
    /// * The payload subsidy is the subsidy of ordinal `blue_score(this block)`.
    fn expected_ordinal_coinbase<T: AsRef<[u8]>>(
        &self,
        base_blue_score: u64,
        daa_score: u64,
        miner_data: MinerData<T>,
        ghostdag_data: &GhostdagData,
        mergeset_rewards: &BlockHashMap<BlockRewardData>,
        mergeset_non_daa: &BlockHashSet,
        shielded_commitment: [u8; 32],
        dev_accrued_parent: u64,
    ) -> CoinbaseResult<CoinbaseTransactionTemplate> {
        if dev_accrued_parent != 0 {
            return Err(CoinbaseError::FiniteEmissionLegacyAccrualCarried(dev_accrued_parent));
        }
        let overflow = || CoinbaseError::RewardAccountingOverflow;
        let slots = mergeset_blue_slots(base_blue_score, ghostdag_data, mergeset_non_daa)?;
        // One KRN reward state per settling block, taken at the highest unit it settles.
        let settled_unit = slots.iter().map(|slot| slot.unit).max().unwrap_or(0);
        let krn_state =
            self.settling_krn_state(&KrnSettlingContext { selected_parent: ghostdag_data.selected_parent, settled_unit, daa_score })?;
        let mut outputs = Vec::with_capacity(slots.len() + 3);
        let mut shares = RewardSplit::default();
        let mut destinations = None;

        for slot in slots {
            if !slot.in_daa_window {
                continue; // legacy: non-DAA blues are not paid (combinatorially near-impossible)
            }
            let reward_data = mergeset_rewards.get(&slot.source).ok_or(CoinbaseError::RewardDataMissing(slot.source))?;
            let mut miner_reward = reward_data.total_fees;
            if slot.subsidy > 0 {
                let mode = reward_mode(slot.unit, &krn_state);
                let resolved = resolve_destinations(&self.finite_emission, mode, &krn_state)?;
                if mode != RewardMode::Bootstrap || destinations.is_none() {
                    destinations = Some(resolved);
                }
                let split = split_subsidy(slot.subsidy, mode);
                miner_reward = miner_reward.checked_add(split.miner).ok_or_else(overflow)?;
                shares.developer = shares.developer.checked_add(split.developer).ok_or_else(overflow)?;
                shares.krn = shares.krn.checked_add(split.krn).ok_or_else(overflow)?;
                shares.community = shares.community.checked_add(split.community).ok_or_else(overflow)?;
            }
            if miner_reward > 0 {
                outputs.push(TransactionOutput::new(miner_reward, reward_data.script_public_key.clone()));
            }
        }

        let mut red_reward = 0u64;
        for red in ghostdag_data.mergeset_reds.iter() {
            let reward_data = mergeset_rewards.get(red).ok_or(CoinbaseError::RewardDataMissing(*red))?;
            red_reward = red_reward.checked_add(reward_data.total_fees).ok_or_else(overflow)?;
        }
        if red_reward > 0 {
            outputs.push(TransactionOutput::new(red_reward, miner_data.script_public_key.clone()));
        }
        if let Some(destinations) = destinations {
            for (amount, destination, name) in [
                (shares.developer, Some(destinations.developer), "developer"),
                (shares.krn, destinations.krn, "KRN"),
                (shares.community, destinations.community, "community"),
            ] {
                if amount > 0 {
                    let script = destination.ok_or(CoinbaseError::FiniteEmissionDestinationMissing(name))?;
                    outputs.push(TransactionOutput::new(amount, script));
                }
            }
        }

        let payload = self.serialize_coinbase_payload(&CoinbaseData {
            blue_score: ghostdag_data.blue_score,
            subsidy: payload_subsidy(base_blue_score, ghostdag_data.blue_score),
            shielded_commitment,
            miner_data,
        })?;
        let tx_version =
            if self.toccata_activation.is_active(daa_score) { constants::TX_VERSION_TOCCATA } else { constants::TX_VERSION };
        Ok(CoinbaseTransactionTemplate {
            tx: Transaction::new(tx_version, vec![], outputs, 0, subnets::SUBNETWORK_ID_COINBASE, 0, payload),
            has_red_reward: red_reward > 0,
            dev_accrued: 0,
        })
    }

    /// Reconcile a locally built expected template before its payouts are
    /// represented as transparent outputs or shielded notes. The rewards and
    /// DAA membership must be taken from the same validated settlement context.
    pub fn reconcile_settlement(
        template: &CoinbaseTransactionTemplate,
        ghostdag_data: &GhostdagData,
        mergeset_rewards: &BlockHashMap<BlockRewardData>,
        mergeset_non_daa: &BlockHashSet,
        deferred_before: u64,
    ) -> Option<CoinbaseSettlement> {
        let mut seen = BlockHashSet::default();
        let mut new_reward_claims = 0u64;
        let mut new_subsidy = 0u64;
        let mut recycled_fees = 0u64;
        for (source, eligible) in Self::settlement_sources(ghostdag_data, mergeset_non_daa) {
            if !seen.insert(*source) {
                return None;
            }
            let reward = mergeset_rewards.get(source)?;
            recycled_fees = recycled_fees.checked_add(reward.total_fees)?;
            if eligible {
                new_reward_claims = new_reward_claims.checked_add(1)?;
                new_subsidy = new_subsidy.checked_add(reward.subsidy)?;
            }
        }
        let total_paid = template.tx.outputs.iter().try_fold(0u64, |total, output| total.checked_add(output.value))?;
        let paid_subsidy = total_paid.checked_sub(recycled_fees)?;
        let deferred_after = template.dev_accrued;
        if paid_subsidy.checked_add(deferred_after)? != new_subsidy.checked_add(deferred_before)? {
            return None;
        }
        Some(CoinbaseSettlement { new_reward_claims, new_subsidy, paid_subsidy, recycled_fees, deferred_before, deferred_after })
    }

    fn settlement_sources<'a>(
        ghostdag_data: &'a GhostdagData,
        mergeset_non_daa: &'a BlockHashSet,
    ) -> impl Iterator<Item = (&'a Hash, bool)> + 'a {
        let blues = ghostdag_data.mergeset_blues.iter().filter(|hash| !mergeset_non_daa.contains(hash)).map(|hash| (hash, true));
        let reds = ghostdag_data.mergeset_reds.iter().map(|hash| (hash, !mergeset_non_daa.contains(hash)));
        blues.chain(reds)
    }

    /// Attribute a validated block's template to unique eligible reward sources.
    /// Selected ownership and the expected digest are verified by the caller.
    pub fn attribute_settlement_claims(
        &self,
        template: &CoinbaseTransactionTemplate,
        ghostdag_data: &GhostdagData,
        mergeset_rewards: &BlockHashMap<BlockRewardData>,
        mergeset_non_daa: &BlockHashSet,
        context: CoinbaseClaimContext,
    ) -> Option<CoinbaseClaimBatch> {
        // Under the ordinal rule the payload subsidies are informational: settle against what
        // the rule actually mints (ordinal subsidy per blue, nothing for reds).
        let effective;
        let mergeset_rewards = match self.ordinal_base(context.daa_score) {
            Some(base) => {
                effective = effective_mergeset_rewards(base, ghostdag_data, mergeset_rewards, mergeset_non_daa).ok()?;
                &effective
            }
            None => mergeset_rewards,
        };
        let settlement =
            Self::reconcile_settlement(template, ghostdag_data, mergeset_rewards, mergeset_non_daa, context.deferred_before)?;
        // The finite-emission path pays every share in the settling block and defers nothing.
        let accrual_active =
            self.dev_fee_accrual_activation.is_active(context.daa_score) && !self.finite_emission.is_active(context.daa_score);
        let mut claims = Vec::new();
        let mut paid_sources = 0u64;
        for (source, eligible) in Self::settlement_sources(ghostdag_data, mergeset_non_daa) {
            if !eligible {
                continue;
            }
            let subsidy = mergeset_rewards.get(source)?.subsidy;
            let cut = if accrual_active { self.dev_fee_cut(subsidy) } else { 0 };
            let paid = subsidy.checked_sub(cut)?;
            paid_sources = paid_sources.checked_add(paid)?;
            claims.push(IssuanceClaim {
                reward_source: *source,
                settlement_block: context.settlement_block,
                selected_index: context.selected_index,
                minted: subsidy,
                paid,
            });
        }
        claims.sort_unstable_by_key(|claim| claim.reward_source);
        let deferred_payout = settlement.paid_subsidy.checked_sub(paid_sources)?;
        if !accrual_active && deferred_payout != 0 {
            return None;
        }
        let deferred_payout = (deferred_payout > 0).then_some(DeveloperPayoutRelease {
            settlement_block: context.settlement_block,
            selected_index: context.selected_index,
            amount: deferred_payout,
        });
        Some(CoinbaseClaimBatch { settlement, claims, deferred_payout })
    }

    /// Re-derive a validated block's H-2 claim batch when its stored settlement record is
    /// damaged. The caller supplies the coinbase total and consensus dev accrual, but not
    /// mergeset fees. The conservation identity determines paid subsidy; the remainder
    /// of the coinbase total is treated as recycled fees. This cannot authenticate fees
    /// independently and must only be used with the block's already validated body.
    /// Under the ordinal gate, source payload subsidies are informational and ignored.
    pub fn rederive_settlement_claims(
        &self,
        coinbase_total_paid: u64,
        ghostdag_data: &GhostdagData,
        subsidy_of: impl Fn(&Hash) -> Option<u64>,
        mergeset_non_daa: &BlockHashSet,
        context: CoinbaseClaimContext,
        deferred_after: u64,
    ) -> Option<CoinbaseClaimBatch> {
        if self.finite_emission.is_active(context.daa_score) && (context.deferred_before != 0 || deferred_after != 0) {
            return None;
        }
        let ordinal_slots = match self.ordinal_base(context.daa_score) {
            Some(base) => Some(mergeset_blue_slots(base, ghostdag_data, mergeset_non_daa).ok()?),
            None => None,
        };
        let effective_subsidy = |source: &Hash| -> Option<u64> {
            if let Some(slots) = &ordinal_slots {
                slots.iter().find(|slot| slot.source == *source).map(|slot| slot.subsidy)
                    .or_else(|| ghostdag_data.mergeset_reds.contains(source).then_some(0))
            } else {
                subsidy_of(source)
            }
        };
        let mut seen = BlockHashSet::default();
        let (mut count, mut minted) = (0u64, 0u64);
        for (source, eligible) in Self::settlement_sources(ghostdag_data, mergeset_non_daa) {
            if !seen.insert(*source) {
                return None;
            }
            if eligible {
                count = count.checked_add(1)?;
                minted = minted.checked_add(effective_subsidy(source)?)?;
            }
        }
        let paid_subsidy = minted.checked_add(context.deferred_before)?.checked_sub(deferred_after)?;
        let recycled_fees = coinbase_total_paid.checked_sub(paid_subsidy)?;
        let settlement = CoinbaseSettlement {
            new_reward_claims: count,
            new_subsidy: minted,
            paid_subsidy,
            recycled_fees,
            deferred_before: context.deferred_before,
            deferred_after,
        };
        let accrual_active = self.dev_fee_accrual_activation.is_active(context.daa_score)
            && !self.finite_emission.is_active(context.daa_score);
        let mut claims = Vec::new();
        let mut paid_sources = 0u64;
        for (source, eligible) in Self::settlement_sources(ghostdag_data, mergeset_non_daa) {
            if !eligible {
                continue;
            }
            let subsidy = effective_subsidy(source)?;
            let cut = if accrual_active { self.dev_fee_cut(subsidy) } else { 0 };
            let paid = subsidy.checked_sub(cut)?;
            paid_sources = paid_sources.checked_add(paid)?;
            claims.push(IssuanceClaim {
                reward_source: *source,
                settlement_block: context.settlement_block,
                selected_index: context.selected_index,
                minted: subsidy,
                paid,
            });
        }
        claims.sort_unstable_by_key(|claim| claim.reward_source);
        let deferred_payout = settlement.paid_subsidy.checked_sub(paid_sources)?;
        if !accrual_active && deferred_payout != 0 {
            return None;
        }
        let deferred_payout = (deferred_payout > 0).then_some(DeveloperPayoutRelease {
            settlement_block: context.settlement_block,
            selected_index: context.selected_index,
            amount: deferred_payout,
        });
        Some(CoinbaseClaimBatch { settlement, claims, deferred_payout })
    }

    pub fn serialize_coinbase_payload<T: AsRef<[u8]>>(&self, data: &CoinbaseData<T>) -> CoinbaseResult<Vec<u8>> {
        let script_pub_key_len = data.miner_data.script_public_key.script().len();
        if script_pub_key_len > self.coinbase_payload_script_public_key_max_len as usize {
            return Err(CoinbaseError::PayloadScriptPublicKeyLenAboveMax(
                script_pub_key_len,
                self.coinbase_payload_script_public_key_max_len,
            ));
        }
        let payload: Vec<u8> = data.blue_score.to_le_bytes().iter().copied()                    // Blue score                   (u64)
            .chain(data.subsidy.to_le_bytes().iter().copied())                                  // Subsidy                      (u64)
            .chain(data.shielded_commitment.iter().copied())                                    // Shielded state root          (32)
            .chain(data.miner_data.script_public_key.version().to_le_bytes().iter().copied())   // Script public key version    (u16)
            .chain((script_pub_key_len as u8).to_le_bytes().iter().copied())                    // Script public key length     (u8)
            .chain(data.miner_data.script_public_key.script().iter().copied())                  // Script public key            
            .chain(data.miner_data.extra_data.as_ref().iter().copied())                         // Extra data
            .collect();

        Ok(payload)
    }

    pub fn modify_coinbase_payload<T: AsRef<[u8]>>(&self, mut payload: Vec<u8>, miner_data: &MinerData<T>) -> CoinbaseResult<Vec<u8>> {
        let script_pub_key_len = miner_data.script_public_key.script().len();
        if script_pub_key_len > self.coinbase_payload_script_public_key_max_len as usize {
            return Err(CoinbaseError::PayloadScriptPublicKeyLenAboveMax(
                script_pub_key_len,
                self.coinbase_payload_script_public_key_max_len,
            ));
        }

        // Keep blue score, subsidy and the shielded commitment (all independent of miner data).
        // Note that truncate does not modify capacity, so the usual case where the payloads are
        // the same size will not trigger a reallocation
        payload.truncate(LENGTH_OF_BLUE_SCORE + LENGTH_OF_SUBSIDY + LENGTH_OF_SHIELDED_COMMITMENT);
        payload.extend(
            miner_data.script_public_key.version().to_le_bytes().iter().copied() // Script public key version (u16)
                .chain((script_pub_key_len as u8).to_le_bytes().iter().copied()) // Script public key length  (u8)
                .chain(miner_data.script_public_key.script().iter().copied())    // Script public key
                .chain(miner_data.extra_data.as_ref().iter().copied()), // Extra data
        );

        Ok(payload)
    }

    pub fn deserialize_coinbase_payload<'a>(&self, payload: &'a [u8]) -> CoinbaseResult<CoinbaseData<&'a [u8]>> {
        if payload.len() < MIN_PAYLOAD_LENGTH {
            return Err(CoinbaseError::PayloadLenBelowMin(payload.len(), MIN_PAYLOAD_LENGTH));
        }

        if payload.len() > self.max_coinbase_payload_len {
            return Err(CoinbaseError::PayloadLenAboveMax(payload.len(), self.max_coinbase_payload_len));
        }

        let mut parser = PayloadParser::new(payload);

        let blue_score = u64::from_le_bytes(parser.take(LENGTH_OF_BLUE_SCORE).try_into().unwrap());
        let subsidy = u64::from_le_bytes(parser.take(LENGTH_OF_SUBSIDY).try_into().unwrap());
        let shielded_commitment: [u8; 32] = parser.take(LENGTH_OF_SHIELDED_COMMITMENT).try_into().unwrap();
        let script_pub_key_version = u16::from_le_bytes(parser.take(LENGTH_OF_SCRIPT_PUB_KEY_VERSION).try_into().unwrap());
        let script_pub_key_len = u8::from_le_bytes(parser.take(LENGTH_OF_SCRIPT_PUB_KEY_LENGTH).try_into().unwrap());

        if script_pub_key_len > self.coinbase_payload_script_public_key_max_len {
            return Err(CoinbaseError::PayloadScriptPublicKeyLenAboveMax(
                script_pub_key_len as usize,
                self.coinbase_payload_script_public_key_max_len,
            ));
        }

        if parser.remaining.len() < script_pub_key_len as usize {
            return Err(CoinbaseError::PayloadCantContainScriptPublicKey(
                payload.len(),
                MIN_PAYLOAD_LENGTH + script_pub_key_len as usize,
            ));
        }

        let script_public_key =
            ScriptPublicKey::new(script_pub_key_version, ScriptVec::from_slice(parser.take(script_pub_key_len as usize)));
        let extra_data = parser.remaining;

        Ok(CoinbaseData { blue_score, subsidy, shielded_commitment, miner_data: MinerData { script_public_key, extra_data } })
    }

    pub fn calc_block_subsidy(&self, daa_score: u64) -> u64 {
        // Disabled-by-default finite schedule; `None` on every network.
        if let Some(slot) = reward_slot(&self.finite_emission, daa_score) {
            return scheduled_subsidy(slot);
        }

        if daa_score < self.deflationary_phase_daa_score {
            return self.pre_deflationary_phase_base_subsidy;
        }

        // Perpetual tail: once the deflationary curve decays below the tail floor, every rewarded
        // block keeps paying the (time-dependent) tail subsidy forever (see the const docs).
        self.curve_subsidy(daa_score).max(self.tail_subsidy(daa_score))
    }

    /// The two-step perpetual tail floor for a given DAA score: `TAIL_SUBSIDY_INITIAL_PER_SEC_SOMPI`
    /// (6 FC/s) up to real month `TAIL_STEP_DOWN_MONTH`, then `TAIL_SUBSIDY_FINAL_PER_SEC_SOMPI`
    /// (0.6 FC/s) forever, each divided by BPS to a per-block amount. Assumes
    /// `daa_score >= deflationary_phase_daa_score`.
    fn tail_subsidy(&self, daa_score: u64) -> u64 {
        // `subsidy_month` returns the table index, which advances `LEGACY_MONTHS_PER_HALVING /
        // SUBSIDY_HALVING_INTERVAL_MONTHS` (=4)× faster than real calendar months; convert back.
        let real_month = self.subsidy_month(daa_score) * SUBSIDY_HALVING_INTERVAL_MONTHS / LEGACY_MONTHS_PER_HALVING;
        let per_sec =
            if real_month < TAIL_STEP_DOWN_MONTH { TAIL_SUBSIDY_INITIAL_PER_SEC_SOMPI } else { TAIL_SUBSIDY_FINAL_PER_SEC_SOMPI };
        // Per-rewarded-block tail = per-second rate / BPS. The tail region is always far past
        // Crescendo activation, so the post-activation (current) BPS applies.
        per_sec.div_ceil(self.bps_history.after())
    }

    /// The deflationary-curve subsidy *without* the perpetual tail floor. Decays to 0 once the
    /// 426-entry monthly table is exhausted. Assumes `daa_score >= deflationary_phase_daa_score`.
    fn curve_subsidy(&self, daa_score: u64) -> u64 {
        let subsidy_month = self.subsidy_month(daa_score) as usize;
        let subsidy_table = if self.bps_history.activation().is_active(daa_score) {
            &self.subsidy_by_month_table_after
        } else {
            &self.subsidy_by_month_table_before
        };
        subsidy_table[subsidy_month.min(subsidy_table.len() - 1)]
    }

    /// Get the subsidy month as function of the current DAA score.
    ///
    /// Note that this function is called only if daa_score >= self.deflationary_phase_daa_score
    fn subsidy_month(&self, daa_score: u64) -> u64 {
        let seconds_since_deflationary_phase_started = if self.crescendo_activation_daa_score < self.deflationary_phase_daa_score {
            // crescendo_activation < deflationary_phase <= daa_score (activated before deflation)
            (daa_score - self.deflationary_phase_daa_score) / self.bps_history.after()
        } else if daa_score < self.crescendo_activation_daa_score {
            // deflationary_phase <= daa_score < crescendo_activation (pre activation)
            (daa_score - self.deflationary_phase_daa_score) / self.bps_history.before()
        } else {
            // Else - deflationary_phase <= crescendo_activation <= daa_score.
            // Count seconds differently before and after Crescendo activation
            (self.crescendo_activation_daa_score - self.deflationary_phase_daa_score) / self.bps_history.before()
                + (daa_score - self.crescendo_activation_daa_score) / self.bps_history.after()
        };

        // Traverse Kaspa's monthly table `LEGACY_MONTHS_PER_HALVING / SUBSIDY_HALVING_INTERVAL_MONTHS`×
        // faster so the subsidy halves every `SUBSIDY_HALVING_INTERVAL_MONTHS` (=3) months. u128 math
        // avoids overflow for far-future DAA scores; the index is clamped to the table in the caller.
        ((seconds_since_deflationary_phase_started as u128 * LEGACY_MONTHS_PER_HALVING as u128)
            / (SECONDS_PER_MONTH as u128 * SUBSIDY_HALVING_INTERVAL_MONTHS as u128)) as u64
    }

    #[cfg(test)]
    pub fn legacy_calc_block_subsidy(&self, daa_score: u64) -> u64 {
        if daa_score < self.deflationary_phase_daa_score {
            return self.pre_deflationary_phase_base_subsidy;
        }

        // Note that this calculation implicitly assumes that block per second = 1 (by assuming daa score diff is in second units).
        // Like `subsidy_month`, the monthly table is traversed 4× faster so the subsidy halves every
        // `SUBSIDY_HALVING_INTERVAL_MONTHS` (=3) months instead of the original 12.
        let table_index = ((daa_score - self.deflationary_phase_daa_score) as u128 * LEGACY_MONTHS_PER_HALVING as u128
            / (SECONDS_PER_MONTH as u128 * SUBSIDY_HALVING_INTERVAL_MONTHS as u128)) as u64;
        assert!(table_index <= usize::MAX as u64);
        let table_index: usize = table_index as usize;
        // 1-BPS curve value with the ZKas reward scale applied (no tail floor; used for tests).
        let table_value = if table_index >= SUBSIDY_BY_MONTH_TABLE.len() {
            *SUBSIDY_BY_MONTH_TABLE.last().unwrap()
        } else {
            SUBSIDY_BY_MONTH_TABLE[table_index]
        };
        scaled_subsidy(table_value, 1)
    }
}

/*
    This table was pre-calculated by calling `calcDeflationaryPeriodBlockSubsidyFloatCalc` (in kaspad-go) for all months until reaching 0 subsidy.
    To regenerate this table, run `TestBuildSubsidyTable` in coinbasemanager_test.go (note the `deflationaryPhaseBaseSubsidy` therein).
    These values represent the reward per second for each month (= reward per block for 1 BPS).
*/
#[rustfmt::skip]
const SUBSIDY_BY_MONTH_TABLE: [u64; 426] = [
	44000000000, 41530469757, 39199543598, 36999442271, 34922823143, 32962755691, 31112698372, 29366476791, 27718263097, 26162556530, 24694165062, 23308188075, 22000000000, 20765234878, 19599771799, 18499721135, 17461411571, 16481377845, 15556349186, 14683238395, 13859131548, 13081278265, 12347082531, 11654094037, 11000000000,
	10382617439, 9799885899, 9249860567, 8730705785, 8240688922, 7778174593, 7341619197, 6929565774, 6540639132, 6173541265, 5827047018, 5500000000, 5191308719, 4899942949, 4624930283, 4365352892, 4120344461, 3889087296, 3670809598, 3464782887, 3270319566, 3086770632, 2913523509, 2750000000, 2595654359,
	2449971474, 2312465141, 2182676446, 2060172230, 1944543648, 1835404799, 1732391443, 1635159783, 1543385316, 1456761754, 1375000000, 1297827179, 1224985737, 1156232570, 1091338223, 1030086115, 972271824, 917702399, 866195721, 817579891, 771692658, 728380877, 687500000, 648913589, 612492868,
	578116285, 545669111, 515043057, 486135912, 458851199, 433097860, 408789945, 385846329, 364190438, 343750000, 324456794, 306246434, 289058142, 272834555, 257521528, 243067956, 229425599, 216548930, 204394972, 192923164, 182095219, 171875000, 162228397, 153123217, 144529071,
	136417277, 128760764, 121533978, 114712799, 108274465, 102197486, 96461582, 91047609, 85937500, 81114198, 76561608, 72264535, 68208638, 64380382, 60766989, 57356399, 54137232, 51098743, 48230791, 45523804, 42968750, 40557099, 38280804, 36132267, 34104319,
	32190191, 30383494, 28678199, 27068616, 25549371, 24115395, 22761902, 21484375, 20278549, 19140402, 18066133, 17052159, 16095095, 15191747, 14339099, 13534308, 12774685, 12057697, 11380951, 10742187, 10139274, 9570201, 9033066, 8526079, 8047547,
	7595873, 7169549, 6767154, 6387342, 6028848, 5690475, 5371093, 5069637, 4785100, 4516533, 4263039, 4023773, 3797936, 3584774, 3383577, 3193671, 3014424, 2845237, 2685546, 2534818, 2392550, 2258266, 2131519, 2011886, 1898968,
	1792387, 1691788, 1596835, 1507212, 1422618, 1342773, 1267409, 1196275, 1129133, 1065759, 1005943, 949484, 896193, 845894, 798417, 753606, 711309, 671386, 633704, 598137, 564566, 532879, 502971, 474742, 448096,
	422947, 399208, 376803, 355654, 335693, 316852, 299068, 282283, 266439, 251485, 237371, 224048, 211473, 199604, 188401, 177827, 167846, 158426, 149534, 141141, 133219, 125742, 118685, 112024, 105736,
	99802, 94200, 88913, 83923, 79213, 74767, 70570, 66609, 62871, 59342, 56012, 52868, 49901, 47100, 44456, 41961, 39606, 37383, 35285, 33304, 31435, 29671, 28006, 26434, 24950,
	23550, 22228, 20980, 19803, 18691, 17642, 16652, 15717, 14835, 14003, 13217, 12475, 11775, 11114, 10490, 9901, 9345, 8821, 8326, 7858, 7417, 7001, 6608, 6237, 5887,
	5557, 5245, 4950, 4672, 4410, 4163, 3929, 3708, 3500, 3304, 3118, 2943, 2778, 2622, 2475, 2336, 2205, 2081, 1964, 1854, 1750, 1652, 1559, 1471, 1389,
	1311, 1237, 1168, 1102, 1040, 982, 927, 875, 826, 779, 735, 694, 655, 618, 584, 551, 520, 491, 463, 437, 413, 389, 367, 347, 327,
	309, 292, 275, 260, 245, 231, 218, 206, 194, 183, 173, 163, 154, 146, 137, 130, 122, 115, 109, 103, 97, 91, 86, 81, 77,
	73, 68, 65, 61, 57, 54, 51, 48, 45, 43, 40, 38, 36, 34, 32, 30, 28, 27, 25, 24, 22, 21, 20, 19, 18,
	17, 16, 15, 14, 13, 12, 12, 11, 10, 10, 9, 9, 8, 8, 7, 7, 6, 6, 6, 5, 5, 5, 4, 4, 4,
	4, 3, 3, 3, 3, 3, 2, 2, 2, 2, 2, 2, 2, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1,
	0,
];

#[cfg(test)]
mod tests {
    use super::*;
    use crate::params::MAINNET_PARAMS;
    use kaspa_consensus_core::{
        config::params::{ForkActivation, Params, SIMNET_PARAMS},
        constants::SOMPI_PER_KASPA,
        network::{NetworkId, NetworkType},
        tx::scriptvec,
    };

    #[test]
    fn calc_high_bps_total_rewards_delta() {
        let legacy_cbm = create_legacy_manager();
        let pre_deflationary_rewards = legacy_cbm.pre_deflationary_phase_base_subsidy * legacy_cbm.deflationary_phase_daa_score;
        let total_rewards: u64 = pre_deflationary_rewards + SUBSIDY_BY_MONTH_TABLE.iter().map(|x| x * SECONDS_PER_MONTH).sum::<u64>();
        let testnet_11_bps = SIMNET_PARAMS.bps();
        // Reference per-block reward for each month = ZKas-scaled, BPS-rounded table value.
        let total_high_bps_rewards_rounded_up: u64 = pre_deflationary_rewards
            + SUBSIDY_BY_MONTH_TABLE
                .iter()
                .map(|x| scaled_subsidy(*x, testnet_11_bps) * testnet_11_bps * SECONDS_PER_MONTH)
                .sum::<u64>();

        let cbm = create_manager(&SIMNET_PARAMS);
        let total_high_bps_rewards: u64 = pre_deflationary_rewards
            + cbm.subsidy_by_month_table_before.iter().map(|x| x * SECONDS_PER_MONTH * cbm.bps().before()).sum::<u64>();
        assert_eq!(
            total_high_bps_rewards_rounded_up, total_high_bps_rewards,
            "scaled subsidy adjusted to bps must match the precomputed table"
        );

        let delta = total_high_bps_rewards as i64 - total_rewards as i64;

        println!("Total rewards: {} sompi => {} KAS", total_rewards, total_rewards / SOMPI_PER_KASPA);
        println!("Total high bps rewards: {} sompi => {} KAS", total_high_bps_rewards, total_high_bps_rewards / SOMPI_PER_KASPA);
        println!("Delta: {} sompi => {} KAS", delta, delta / SOMPI_PER_KASPA as i64);
    }

    #[test]
    fn subsidy_by_month_table_test() {
        let cbm = create_legacy_manager();
        cbm.subsidy_by_month_table_before.iter().enumerate().for_each(|(i, x)| {
            assert_eq!(
                scaled_subsidy(SUBSIDY_BY_MONTH_TABLE[i], 1),
                *x,
                "for 1 BPS, scaled const table and precomputed values must match"
            );
        });

        for network_id in NetworkId::iter() {
            let cbm = create_manager(&network_id.into());
            cbm.subsidy_by_month_table_before.iter().enumerate().for_each(|(i, x)| {
                assert_eq!(
                    scaled_subsidy(SUBSIDY_BY_MONTH_TABLE[i], cbm.bps().before()),
                    *x,
                    "{}: locally computed and precomputed values must match",
                    network_id
                );
            });
            cbm.subsidy_by_month_table_after.iter().enumerate().for_each(|(i, x)| {
                assert_eq!(
                    scaled_subsidy(SUBSIDY_BY_MONTH_TABLE[i], cbm.bps().after()),
                    *x,
                    "{}: locally computed and precomputed values must match",
                    network_id
                );
            });
        }
    }

    /// Takes over 60 seconds, run with the following command line:
    /// `cargo test --release --package kaspa-consensus --lib -- processes::coinbase::tests::verify_crescendo_emission_schedule --exact --nocapture --ignored`
    #[test]
    #[ignore = "long"]
    fn verify_crescendo_emission_schedule() {
        // No need to loop over all nets since the relevant params are only
        // deflation and activation DAA scores (and the test is long anyway)
        for network_id in [NetworkId::new(NetworkType::Mainnet)] {
            let mut params: Params = network_id.into();
            params.crescendo_activation = ForkActivation::never();
            let cbm = create_manager(&params);
            let (baseline_epochs, baseline_total) = calculate_emission(cbm);

            let mut activations = vec![10000, 33444444, 120727479];
            for network_id in NetworkId::iter() {
                let activation = Params::from(network_id).crescendo_activation;
                if activation != ForkActivation::never() && activation != ForkActivation::always() {
                    activations.push(activation.daa_score());
                }
            }

            // Loop over a few random activation points + specified activation points for all nets
            for activation in activations {
                params.crescendo_activation = ForkActivation::new(activation);
                let cbm = create_manager(&params);
                let (new_epochs, new_total) = calculate_emission(cbm);

                // Epochs only represents the number of times the subsidy changed (lower after activation due to rounding)
                println!("BASELINE:\t{}\tepochs, total emission: {}", baseline_epochs, baseline_total);
                println!("CRESCENDO:\t{}\tepochs, total emission: {}, activation: {}", new_epochs, new_total, activation);

                let diff = (new_total as i64 - baseline_total as i64) / SOMPI_PER_KASPA as i64;
                assert!(diff.abs() <= 51, "activation: {}", activation);
                println!("DIFF (KAS): {}", diff);
            }
        }
    }

    fn calculate_emission(cbm: CoinbaseManager) -> (u64, u64) {
        let activation = cbm.bps().activation().daa_score();
        let mut current = 0;
        let mut total = 0;
        let mut epoch = 0u64;
        // Use the tail-free curve subsidy for finite-emission accounting: with the perpetual tail
        // floor `calc_block_subsidy` never reaches 0, so this loop would not terminate.
        let mut prev = cbm.curve_subsidy(0);
        loop {
            let subsidy = cbm.curve_subsidy(current);
            // Pre activation we expect the legacy calc (1bps)
            if current < activation {
                assert_eq!(cbm.legacy_calc_block_subsidy(current), subsidy);
            }
            if subsidy == 0 {
                break;
            }
            total += subsidy;
            if subsidy != prev {
                println!("epoch: {}, subsidy: {}", epoch, subsidy);
                prev = subsidy;
                epoch += 1;
            }
            current += 1;
        }

        (epoch, total)
    }

    #[test]
    fn subsidy_test() {
        const PRE_DEFLATIONARY_PHASE_BASE_SUBSIDY: u64 = 50000000000;
        const DEFLATIONARY_PHASE_INITIAL_SUBSIDY: u64 = 44000000000;
        const SECONDS_PER_MONTH: u64 = 2629800;
        // ZKas halves every 3 months (see SUBSIDY_HALVING_INTERVAL_MONTHS).
        const SECONDS_PER_HALVING: u64 = SECONDS_PER_MONTH * 3;

        for network_id in NetworkId::iter() {
            let mut params: Params = network_id.into();
            if params.crescendo_activation != ForkActivation::always() {
                // We test activation scenarios in verify_crescendo_emission_schedule
                params.crescendo_activation = ForkActivation::never();
            }
            let cbm = create_manager(&params);
            let bps = params.bps_history().before();

            let pre_deflationary_phase_base_subsidy = PRE_DEFLATIONARY_PHASE_BASE_SUBSIDY / bps;
            // Initial deflationary subsidy carries the ZKas reward scale (see `scaled_subsidy`).
            let deflationary_phase_initial_subsidy = scaled_subsidy(DEFLATIONARY_PHASE_INITIAL_SUBSIDY, bps);
            let blocks_per_halving = SECONDS_PER_HALVING * bps;

            struct Test {
                name: &'static str,
                daa_score: u64,
                expected: u64,
            }

            let mut tests = vec![
                Test {
                    name: "first mined block",
                    daa_score: 1,
                    expected: if params.deflationary_phase_daa_score > 0 {
                        pre_deflationary_phase_base_subsidy
                    } else {
                        deflationary_phase_initial_subsidy
                    },
                },
                Test {
                    name: "start of deflationary phase",
                    daa_score: params.deflationary_phase_daa_score,
                    expected: deflationary_phase_initial_subsidy,
                },
                Test {
                    name: "after one halving",
                    daa_score: params.deflationary_phase_daa_score + blocks_per_halving,
                    expected: deflationary_phase_initial_subsidy / 2,
                },
                Test {
                    name: "after 2 halvings",
                    daa_score: params.deflationary_phase_daa_score + 2 * blocks_per_halving,
                    expected: deflationary_phase_initial_subsidy / 4,
                },
                Test {
                    name: "after 5 halvings",
                    daa_score: params.deflationary_phase_daa_score + 5 * blocks_per_halving,
                    expected: deflationary_phase_initial_subsidy / 32,
                },
                Test {
                    // Far past the tail crossover (32 halvings = month 96): the curve value here is
                    // a tiny fraction of a sompi after scaling, so the perpetual tail floor is what
                    // actually gets paid — here the final 0.3 FC floor (applied via the
                    // `.max(cbm.tail_subsidy(..))` below, which is past `TAIL_STEP_DOWN_MONTH`).
                    name: "after 32 halvings",
                    daa_score: params.deflationary_phase_daa_score + 32 * blocks_per_halving,
                    expected: scaled_subsidy(DEFLATIONARY_PHASE_INITIAL_SUBSIDY / 2_u64.pow(32), bps),
                },
                Test {
                    name: "just before subsidy depleted",
                    daa_score: params.deflationary_phase_daa_score + 35 * blocks_per_halving,
                    expected: scaled_subsidy(1, bps),
                },
                Test {
                    name: "after subsidy depleted (curve → 0, tail takes over)",
                    daa_score: params.deflationary_phase_daa_score + 36 * blocks_per_halving,
                    expected: 0,
                },
            ];

            if params.deflationary_phase_daa_score > 0 {
                tests.push(Test {
                    name: "before deflationary phase",
                    daa_score: params.deflationary_phase_daa_score - 1,
                    expected: pre_deflationary_phase_base_subsidy,
                });
            }

            for t in tests {
                // The live subsidy is floored at the two-step perpetual tail; once the curve decays
                // below the tail floor (the deep-halving cases, and even "after 5 halvings" where the
                // scaled curve is already under 0.6 FC) the tail is what actually gets paid. The floor
                // itself is time-dependent (0.6 FC before month 24, 0.3 FC after). The tail (like
                // `subsidy_month`) is only defined once the deflationary phase has started; before it,
                // the flat pre-deflationary base subsidy is paid and no tail floor applies.
                let expected_live = if t.daa_score < params.deflationary_phase_daa_score {
                    t.expected
                } else {
                    t.expected.max(cbm.tail_subsidy(t.daa_score))
                };
                assert_eq!(cbm.calc_block_subsidy(t.daa_score), expected_live, "{} test '{}' failed", network_id, t.name);
                if bps == 1 {
                    // legacy_calc_block_subsidy is the tail-free curve, so it matches the raw expectation.
                    assert_eq!(cbm.legacy_calc_block_subsidy(t.daa_score), t.expected, "{} test '{}' failed", network_id, t.name);
                }
            }
        }
    }

    #[test]
    fn payload_serialization_test() {
        let cbm = create_manager(&MAINNET_PARAMS);

        let script_data = [33u8, 255];
        let extra_data = [2u8, 3];
        let data = CoinbaseData {
            blue_score: 56,
            subsidy: 44000000000,
            // A non-trivial commitment so the round-trip actually exercises the 32 bytes.
            shielded_commitment: core::array::from_fn(|i| i as u8 ^ 0xa5),
            miner_data: MinerData {
                script_public_key: ScriptPublicKey::new(0, ScriptVec::from_slice(&script_data)),
                extra_data: &extra_data as &[u8],
            },
        };

        let payload = cbm.serialize_coinbase_payload(&data).unwrap();
        // The commitment occupies exactly 32 bytes between subsidy and the script-pub-key version.
        assert_eq!(&payload[LENGTH_OF_BLUE_SCORE + LENGTH_OF_SUBSIDY..][..32], &data.shielded_commitment);
        let deserialized_data = cbm.deserialize_coinbase_payload(&payload).unwrap();

        assert_eq!(data, deserialized_data);
    }

    #[test]
    fn modify_payload_test() {
        let cbm = create_manager(&MAINNET_PARAMS);

        let script_data = [33u8, 255];
        let extra_data = [2u8, 3, 23, 98];
        let data = CoinbaseData {
            blue_score: 56345,
            subsidy: 44000000000,
            shielded_commitment: [0x5c; 32],
            miner_data: MinerData {
                script_public_key: ScriptPublicKey::new(0, ScriptVec::from_slice(&script_data)),
                extra_data: &extra_data,
            },
        };

        let data2 = CoinbaseData {
            blue_score: data.blue_score,
            subsidy: data.subsidy,
            // The commitment is not miner data, so `modify_coinbase_payload` must preserve it.
            shielded_commitment: data.shielded_commitment,
            miner_data: MinerData {
                // Modify only miner data
                script_public_key: ScriptPublicKey::new(0, ScriptVec::from_slice(&[33u8, 255, 33])),
                extra_data: &[2u8, 3, 23, 98, 34, 34] as &[u8],
            },
        };

        let mut payload = cbm.serialize_coinbase_payload(&data).unwrap();
        payload = cbm.modify_coinbase_payload(payload, &data2.miner_data).unwrap(); // Update the payload with the modified miner data
        let deserialized_data = cbm.deserialize_coinbase_payload(&payload).unwrap();

        assert_eq!(data2, deserialized_data);
    }

    #[test]
    fn expected_coinbase_transaction_selects_version_by_toccata_activation() {
        let mut params = MAINNET_PARAMS.clone();
        params.toccata_activation = ForkActivation::new(100);
        let cbm = create_manager(&params);
        let miner_data = MinerData::new(ScriptPublicKey::new(0, scriptvec![1, 2, 3]), vec![4, 5, 6]);
        let ghostdag_data = GhostdagData::default();
        let mergeset_rewards = Default::default();
        let mergeset_non_daa = Default::default();

        let pre_activation = cbm
            .expected_coinbase_transaction(
                99,
                miner_data.clone(),
                &ghostdag_data,
                &mergeset_rewards,
                &mergeset_non_daa,
                [0u8; 32],
                0,
                0,
            )
            .unwrap();
        let post_activation = cbm
            .expected_coinbase_transaction(100, miner_data, &ghostdag_data, &mergeset_rewards, &mergeset_non_daa, [0u8; 32], 0, 0)
            .unwrap();

        assert_eq!(pre_activation.tx.version, constants::TX_VERSION);
        assert_eq!(post_activation.tx.version, constants::TX_VERSION_TOCCATA);
    }

    #[test]
    fn dev_fee_skims_subsidy_to_dev_recipient() {
        use kaspa_consensus_core::config::params::ZKAS_DEV_FEE_RECIPIENT;
        use kaspa_hashes::Hash;
        use std::sync::Arc;

        // MAINNET_PARAMS carries the 5% dev fee.
        assert_eq!(MAINNET_PARAMS.dev_fee_permille, 50);
        assert_eq!(MAINNET_PARAMS.dev_fee_recipient, Some(ZKAS_DEV_FEE_RECIPIENT));
        let cbm = create_manager(&MAINNET_PARAMS);

        let subsidy = 1_000_000_000u64;
        let fees = 123_456u64;
        let blue = Hash::from_bytes([7u8; 32]);
        let blue_script = ScriptPublicKey::new(0, ScriptVec::from_slice(&[9u8, 9, 9]));

        let ghostdag_data = GhostdagData { mergeset_blues: Arc::new(vec![blue]), blue_score: 1, ..Default::default() };

        let mut mergeset_rewards: BlockHashMap<BlockRewardData> = Default::default();
        mergeset_rewards.insert(blue, BlockRewardData::new(subsidy, fees, blue_script.clone()));
        let non_daa: BlockHashSet = Default::default();

        let miner_data = MinerData::new(ScriptPublicKey::new(0, scriptvec![1, 2, 3]), vec![]);
        let tx =
            cbm.expected_coinbase_transaction(0, miner_data, &ghostdag_data, &mergeset_rewards, &non_daa, [0u8; 32], 0, 0).unwrap().tx;

        // Exactly two outputs: the reduced miner reward, then the dev fee (appended last).
        assert_eq!(tx.outputs.len(), 2, "one miner output + one dev output");
        let dev_cut = subsidy * 50 / 1000; // 5% of subsidy only
        assert_eq!(tx.outputs[0].value, (subsidy - dev_cut) + fees, "miner reward reduced by dev cut; fees untouched");
        assert_eq!(tx.outputs[0].script_public_key, blue_script);
        assert_eq!(tx.outputs[1].value, dev_cut);
        assert_eq!(tx.outputs[1].script_public_key, ScriptPublicKey::new(0, ScriptVec::from_slice(&ZKAS_DEV_FEE_RECIPIENT)));
        // Value is conserved — the split neither mints nor burns.
        assert_eq!(tx.outputs[0].value + tx.outputs[1].value, subsidy + fees);

        // The dev recipient decodes as a canonical Orchard address and mints a valid coinbase note.
        let recipient: [u8; 43] = tx.outputs[1].script_public_key.script()[..43].try_into().unwrap();
        let mut seed = tx.id().as_bytes().to_vec();
        seed.extend_from_slice(&1u32.to_le_bytes());
        let desc = kaspa_shielded_core::coinbase::derive_coinbase_note_desc(recipient, &seed);
        kaspa_shielded_core::coinbase::coinbase_note(&desc, dev_cut).expect("dev recipient must be a canonical Orchard address");

        // With no recipient the manager produces no dev output and pays the full reward to the miner.
        let no_fee = CoinbaseManager::new(
            150,
            204,
            0,
            50_000_000_000,
            ForkedParam::new_const(1),
            ForkActivation::never(),
            50,
            None,
            ForkActivation::never(),
            1_000,
        );
        let tx2 = no_fee
            .expected_coinbase_transaction(
                0,
                MinerData::new(ScriptPublicKey::new(0, scriptvec![1, 2, 3]), vec![]),
                &ghostdag_data,
                &mergeset_rewards,
                &non_daa,
                [0u8; 32],
                0,
                0,
            )
            .unwrap()
            .tx;
        assert_eq!(tx2.outputs.len(), 1, "no dev recipient => no dev output");
        assert_eq!(tx2.outputs[0].value, subsidy + fees, "full reward to miner when dev fee disabled");
    }

    #[test]
    fn reconciles_coinbase_settlement_checkpoint_with_red_fees_and_deferred_payout() {
        use crate::model::stores::{
            issuance_checkpoint::{DbIssuanceCheckpoint, IssuanceCheckpointAnchor, LocalIssuanceReplay},
            selected_chain::{DbSelectedChainStore, SelectedChainStore},
        };
        use kaspa_consensus_core::{
            ChainPath,
            config::params::MAINNET_PARAMS,
            issuance_checkpoint::{IssuanceCommitmentField, VerificationError},
        };
        use kaspa_database::prelude::{CachePolicy, ConnBuilder, DeferredDbBatch};
        use kaspa_hashes::Hash;
        use parking_lot::RwLock;
        use rocksdb::WriteBatch;
        use std::sync::Arc;

        let mut params = MAINNET_PARAMS.clone();
        params.dev_fee_accrual_activation = ForkActivation::new(100);
        params.dev_fee_payout_interval = 10;
        let manager = create_manager(&params);
        let [blue, red, fee_only, network, parent, current] = [1, 2, 3, 4, 5, 6].map(Hash::from_u64_word);
        let ghostdag =
            GhostdagData { mergeset_blues: Arc::new(vec![blue]), mergeset_reds: Arc::new(vec![red, fee_only]), ..Default::default() };
        let script = ScriptPublicKey::new(0, ScriptVec::from_slice(&[1, 2, 3]));
        let mut rewards = BlockHashMap::default();
        for (hash, subsidy, fees) in [(blue, 1_000, 9), (red, 2_000, 11), (fee_only, 5_000, 13)] {
            rewards.insert(hash, BlockRewardData::new(subsidy, fees, script.clone()));
        }
        let mut non_daa = BlockHashSet::default();
        non_daa.insert(fee_only);
        let build = |daa, accrued, rewards: &BlockHashMap<BlockRewardData>| {
            manager
                .expected_coinbase_transaction(
                    daa,
                    MinerData::new(script.clone(), vec![]),
                    &ghostdag,
                    rewards,
                    &non_daa,
                    [0; 32],
                    daa - 1,
                    accrued,
                )
                .unwrap()
        };
        let mut template = build(101, 30, &rewards);
        let settlement = CoinbaseManager::reconcile_settlement(&template, &ghostdag, &rewards, &non_daa, 30).unwrap();
        assert_eq!(
            settlement,
            CoinbaseSettlement {
                new_reward_claims: 2,
                new_subsidy: 3_000,
                paid_subsidy: 2_850,
                recycled_fees: 33,
                deferred_before: 30,
                deferred_after: 180
            }
        );
        let context = CoinbaseClaimContext { settlement_block: current, selected_index: 2, daa_score: 101, deferred_before: 30 };
        let attributed = manager.attribute_settlement_claims(&template, &ghostdag, &rewards, &non_daa, context).unwrap();
        assert_eq!(attributed.settlement, settlement);
        assert!(attributed.deferred_payout.is_none());
        assert_eq!(attributed.claims.iter().map(|claim| claim.reward_source).collect::<Vec<_>>(), [blue, red]);
        let prior_claim =
            IssuanceClaim { reward_source: Hash::from_u64_word(7), settlement_block: parent, selected_index: 1, minted: 30, paid: 0 };
        const CAP: u64 = 2_900_000_000_000_000_000;
        let previous = IssuanceCheckpoint::derive_from_claims(network, parent, CAP, &[network, parent], &[prior_claim]).unwrap();
        let mut claims = attributed.claims;
        claims.push(prior_claim);
        let next = IssuanceCheckpoint::derive_from_claims(network, current, CAP, &[network, parent, current], &claims).unwrap();
        assert_eq!((next.claim_count, next.minted, next.paid, next.deferred), (3, 3_030, 2_850, 180));
        assert!(settlement.matches_checkpoint_transition(&previous, &next));
        assert!(!settlement.matches_checkpoint_transition(
            &IssuanceCheckpoint { claim_count: u64::MAX, ..previous },
            &IssuanceCheckpoint { claim_count: 1, ..next }
        ));
        assert!(!settlement.matches_checkpoint_transition(&previous, &IssuanceCheckpoint { paid: 2_849, deferred: 181, ..next }));

        let temp = kaspa_database::utils::get_kaspa_tempdir();
        let connect = || ConnBuilder::default().with_files_limit(10).with_db_path(temp.path().to_owned()).build().unwrap();
        let make_anchor = |checkpoint: IssuanceCheckpoint, selected_index| IssuanceCheckpointAnchor {
            network_id: network,
            pruning_point: checkpoint.pruning_point,
            selected_index,
            supply_cap: 2_900_000_000_000_000_000,
            expected_commitment: checkpoint.commitment(),
        };
        let previous_anchor = make_anchor(previous, 1);
        let next_anchor = make_anchor(next, 2);
        {
            let db = connect();
            let mut selected = DbSelectedChainStore::new(db.clone(), CachePolicy::Empty);
            let mut init = WriteBatch::default();
            selected.init_with_pruning_point(&mut init, network).unwrap();
            db.write(init).unwrap();
            let mut add = WriteBatch::default();
            selected.apply_changes(&mut add, &ChainPath { removed: vec![], added: vec![parent, current] }).unwrap();
            db.write(add).unwrap();
            let selected = RwLock::new(selected);
            let guard = selected.read();
            let store = DbIssuanceCheckpoint::new(db.clone());

            let mut missing = DeferredDbBatch::new(db.clone());
            assert!(
                store.stage_reconciled_transition(&mut missing, &guard, previous_anchor, next_anchor, &next, &settlement).is_err()
            );
            assert!(missing.commit().is_err());
            let mut batch = DeferredDbBatch::new(db.clone());
            store.stage(&mut batch, &guard, previous_anchor, &previous).unwrap();
            batch.commit().unwrap();

            for mutated in [
                IssuanceCheckpoint { paid: 2_849, deferred: 181, ..next },
                IssuanceCheckpoint { claim_count: 2, ..next },
                IssuanceCheckpoint { claim_count: 4, ..next },
            ] {
                let mut rejected = DeferredDbBatch::new(db.clone());
                assert!(
                    store
                        .stage_reconciled_transition(
                            &mut rejected,
                            &guard,
                            previous_anchor,
                            make_anchor(mutated, 2),
                            &mutated,
                            &settlement
                        )
                        .is_err()
                );
                assert!(rejected.commit().is_err());
            }

            let mut unsubmitted = DeferredDbBatch::new(db);
            store.stage_reconciled_transition(&mut unsubmitted, &guard, previous_anchor, next_anchor, &next, &settlement).unwrap();
            drop(unsubmitted);
        }
        {
            let db = connect();
            let selected = RwLock::new(DbSelectedChainStore::new(db.clone(), CachePolicy::Empty));
            let guard = selected.read();
            let store = DbIssuanceCheckpoint::new(db.clone());
            assert_eq!(store.load(&guard, previous_anchor).unwrap(), Some(previous));
            let replay = LocalIssuanceReplay {
                network_genesis: network,
                supply_cap: CAP,
                selected_path: &[network, parent, current],
                claims: &claims,
                releases: &[],
            };
            let anchor = store.derive_anchor_from_local_replay(&guard, replay).unwrap();
            assert_eq!(anchor.expected_commitment, next_anchor.expected_commitment);
            let mut batch = DeferredDbBatch::new(db);
            store.stage_reconciled_transition(&mut batch, &guard, previous_anchor, anchor, &next, &settlement).unwrap();
            batch.commit().unwrap();
        }
        {
            let db = connect();
            let selected = RwLock::new(DbSelectedChainStore::new(db.clone(), CachePolicy::Empty));
            let guard = selected.read();
            let store = DbIssuanceCheckpoint::new(db);
            assert_eq!(store.load(&guard, next_anchor).unwrap(), Some(next));
            assert!(store.load(&guard, previous_anchor).is_err());
        }

        let payout = build(110, 180, &rewards);
        let paid = CoinbaseManager::reconcile_settlement(&payout, &ghostdag, &rewards, &non_daa, 180).unwrap();
        assert_eq!(
            paid,
            CoinbaseSettlement {
                new_reward_claims: 2,
                new_subsidy: 3_000,
                paid_subsidy: 3_180,
                recycled_fees: 33,
                deferred_before: 180,
                deferred_after: 0
            }
        );
        let payout_context = CoinbaseClaimContext { daa_score: 110, deferred_before: 180, ..context };
        let attributed_payout = manager.attribute_settlement_claims(&payout, &ghostdag, &rewards, &non_daa, payout_context).unwrap();
        assert_eq!(attributed_payout.settlement, paid);
        let release = attributed_payout.deferred_payout.unwrap();
        assert_eq!(release, DeveloperPayoutRelease { settlement_block: current, selected_index: 2, amount: 330 });
        assert_eq!(attributed_payout.claims.iter().map(|claim| claim.paid).sum::<u64>(), 2_850);
        let prior_liability = IssuanceClaim { minted: 180, ..prior_claim };
        let prior_payout_checkpoint =
            IssuanceCheckpoint::derive_from_claims(network, parent, CAP, &[network, parent], &[prior_liability]).unwrap();
        let mut payout_claims = attributed_payout.claims;
        payout_claims.push(prior_liability);
        let payout_checkpoint = IssuanceCheckpoint::derive_from_settlements(
            network,
            current,
            CAP,
            &[network, parent, current],
            &payout_claims,
            &[release],
        )
        .unwrap();
        assert_eq!((payout_checkpoint.minted, payout_checkpoint.paid, payout_checkpoint.deferred), (3_180, 3_180, 0));
        assert!(paid.matches_checkpoint_transition(&prior_payout_checkpoint, &payout_checkpoint));

        let path = [network, parent, current];
        let verify = |wire: &[u8], path: &[Hash], releases: &[DeveloperPayoutRelease]| {
            IssuanceCommitmentField::decode(wire).unwrap().verify_local_settlement(
                network,
                current,
                CAP,
                path,
                &payout_claims,
                releases,
            )
        };
        let wire = IssuanceCommitmentField::from_checkpoint(&payout_checkpoint).encode();
        assert_eq!(verify(&wire, &path, &[release]), Ok(payout_checkpoint));
        let substituted = IssuanceCheckpoint { ordered_claims_root: fee_only, ..payout_checkpoint };
        let wrong_wire = IssuanceCommitmentField::from_checkpoint(&substituted).encode();
        assert_eq!(verify(&wrong_wire, &path, &[release]), Err(VerificationError::CommitmentMismatch));
        assert_eq!(verify(&wire, &[fee_only, parent, current], &[release]), Err(VerificationError::WrongContext));
        let stale = DeveloperPayoutRelease { settlement_block: red, ..release };
        assert_eq!(verify(&wire, &path, &[stale]), Err(VerificationError::OffSelectedPath));
        assert_eq!(verify(&wire, &path, &[release, release]), Err(VerificationError::DuplicateDeveloperRelease));

        let mut zero_subsidy_rewards = rewards.clone();
        for (source, fees) in [(blue, 9), (red, 11)] {
            zero_subsidy_rewards.insert(source, BlockRewardData::new(0, fees, script.clone()));
        }
        let zero_subsidy_template = build(101, 30, &zero_subsidy_rewards);
        let zero_subsidy =
            manager.attribute_settlement_claims(&zero_subsidy_template, &ghostdag, &zero_subsidy_rewards, &non_daa, context).unwrap();
        assert_eq!((zero_subsidy.settlement.new_reward_claims, zero_subsidy.settlement.new_subsidy), (2, 0));
        assert_eq!(zero_subsidy.settlement.recycled_fees, 33);
        assert_eq!(
            zero_subsidy.claims.iter().map(|claim| (claim.reward_source, claim.minted)).collect::<Vec<_>>(),
            [(blue, 0), (red, 0)]
        );

        template.tx.outputs[0].value = u64::MAX;
        assert!(CoinbaseManager::reconcile_settlement(&template, &ghostdag, &rewards, &non_daa, 30).is_none());
        let duplicate = GhostdagData { mergeset_reds: Arc::new(vec![blue, red, fee_only]), ..ghostdag };
        assert!(CoinbaseManager::reconcile_settlement(&payout, &duplicate, &rewards, &non_daa, 180).is_none());
        assert!(manager.attribute_settlement_claims(&payout, &duplicate, &rewards, &non_daa, payout_context).is_none());
    }

    /// Dev-fee accrual: before activation every block mints its own cut; after it the
    /// cut is carried and paid as one note per interval. The property that matters is
    /// conservation — the same sompi reach the dev fund either way, so the change is a
    /// batching change, not an emission change.
    #[test]
    fn dev_fee_accrual_batches_the_same_value_it_used_to_mint_every_block() {
        use kaspa_consensus_core::BlockHashSet;
        use kaspa_consensus_core::config::params::{MAINNET_PARAMS, ZKAS_DEV_FEE_RECIPIENT};
        use kaspa_hashes::Hash;
        use std::sync::Arc;

        const INTERVAL: u64 = 10;
        const ACTIVATION: u64 = 100;
        let mut params = MAINNET_PARAMS.clone();
        params.dev_fee_accrual_activation = ForkActivation::new(ACTIVATION);
        params.dev_fee_payout_interval = INTERVAL;
        let cbm = create_manager(&params);

        let subsidy = 1_000_000_000u64;
        let dev_cut = subsidy * 50 / 1000;
        let blue = Hash::from_bytes([7u8; 32]);
        let blue_script = ScriptPublicKey::new(0, ScriptVec::from_slice(&[9u8, 9, 9]));
        let ghostdag_data = GhostdagData { mergeset_blues: Arc::new(vec![blue]), blue_score: 1, ..Default::default() };
        let mut mergeset_rewards: BlockHashMap<BlockRewardData> = Default::default();
        mergeset_rewards.insert(blue, BlockRewardData::new(subsidy, 0, blue_script.clone()));
        let non_daa: BlockHashSet = Default::default();
        let dev_spk = ScriptPublicKey::new(0, ScriptVec::from_slice(&ZKAS_DEV_FEE_RECIPIENT));

        let build = |daa: u64, parent_daa: u64, accrued: u64| {
            cbm.expected_coinbase_transaction(
                daa,
                MinerData::new(ScriptPublicKey::new(0, scriptvec![1, 2, 3]), vec![]),
                &ghostdag_data,
                &mergeset_rewards,
                &non_daa,
                [0u8; 32],
                parent_daa,
                accrued,
            )
            .unwrap()
        };

        // Before activation: a dev note in every block, nothing accrues.
        let before = build(ACTIVATION - 1, ACTIVATION - 2, 0);
        assert_eq!(before.tx.outputs.len(), 2, "pre-activation shape is unchanged");
        assert_eq!(before.tx.outputs[1].value, dev_cut);
        assert_eq!(before.dev_accrued, 0, "nothing is carried before activation");

        // After activation, walk a whole interval one block at a time and total up
        // both what was paid out and what remains carried.
        let (mut accrued, mut paid_out, mut payout_blocks) = (0u64, 0u64, 0usize);
        let first = ACTIVATION;
        let last = ACTIVATION + 2 * INTERVAL;
        for daa in first..last {
            let t = build(daa, daa - 1, accrued);
            let dev_outputs: Vec<_> = t.tx.outputs.iter().filter(|o| o.script_public_key == dev_spk).collect();
            if cbm.is_dev_fee_payout(daa - 1, daa) {
                assert_eq!(dev_outputs.len(), 1, "a payout block pays exactly one dev note (daa {daa})");
                paid_out += dev_outputs[0].value;
                payout_blocks += 1;
                assert_eq!(t.dev_accrued, 0, "the balance resets after paying out");
            } else {
                assert!(dev_outputs.is_empty(), "a non-payout block mints no dev note (daa {daa})");
                assert_eq!(t.dev_accrued, accrued + dev_cut, "the cut is carried, not dropped");
            }
            accrued = t.dev_accrued;
        }

        // Conservation: every sompi the old scheme would have minted is either paid or
        // still carried. This is the invariant the whole change rests on.
        let blocks = last - first;
        assert_eq!(paid_out + accrued, dev_cut * blocks, "accrual must neither mint nor burn dev fee");
        assert_eq!(payout_blocks, 2, "one payout per interval crossed");
    }

    /// The payout test is "crossed an interval boundary", not "landed on one". A DAG
    /// block's DAA score advances by however many blocks it merged, so it routinely
    /// steps over the boundary — and a rule written as `daa % interval == 0` would skip
    /// the payout entirely, silently stranding the fee forever.
    #[test]
    fn dev_fee_payout_triggers_on_crossing_not_on_landing() {
        use kaspa_consensus_core::config::params::MAINNET_PARAMS;
        let mut params = MAINNET_PARAMS.clone();
        params.dev_fee_payout_interval = 10;
        let cbm = create_manager(&params);

        assert!(cbm.is_dev_fee_payout(9, 10), "landing exactly on the boundary pays");
        assert!(cbm.is_dev_fee_payout(8, 13), "stepping over the boundary pays");
        assert!(!cbm.is_dev_fee_payout(11, 13), "a step inside one interval does not");
        assert!(!cbm.is_dev_fee_payout(10, 10), "no advance, no payout");
        assert!(cbm.is_dev_fee_payout(5, 25), "a multi-interval jump still pays once");
    }

    /// Default params must select the legacy subsidy on every network: compare each
    /// network's manager, built as `services.rs` builds it, against one that never saw
    /// the finite-emission parameters and against an independent legacy formula.
    #[test]
    fn finite_emission_default_params_yield_legacy_subsidy_on_every_network() {
        use kaspa_hashes::Hash;
        use std::sync::Arc;

        let blue = Hash::from_bytes([7u8; 32]);
        let red = Hash::from_bytes([8u8; 32]);
        let ghostdag_data = GhostdagData {
            mergeset_blues: Arc::new(vec![blue]),
            mergeset_reds: Arc::new(vec![red]),
            blue_score: 9,
            ..Default::default()
        };
        let mut mergeset_rewards: BlockHashMap<BlockRewardData> = Default::default();
        mergeset_rewards.insert(blue, BlockRewardData::new(1_234_567_891, 13, ScriptPublicKey::new(0, scriptvec![9, 9, 9])));
        mergeset_rewards.insert(red, BlockRewardData::new(999_999_999, 7, ScriptPublicKey::new(0, scriptvec![8, 8])));
        let non_daa: BlockHashSet = Default::default();
        let miner_data = MinerData::new(ScriptPublicKey::new(0, scriptvec![1, 2, 3]), vec![4u8]);

        for network_id in NetworkId::iter() {
            let params: Params = network_id.into();
            assert_eq!(params.finite_emission, FiniteEmissionParams::DISABLED, "{network_id} must not activate the correction");
            let attached = create_manager(&params);
            let untouched = create_manager_without_finite_emission(&params);
            let bps = params.bps_history().after();
            let deflation = params.deflationary_phase_daa_score;
            let samples = [
                0,
                1,
                2,
                1_499,
                1_500,
                1_501,
                deflation.saturating_sub(1),
                deflation,
                deflation.saturating_add(1),
                757_000,
                bps * 86_400 * 365,
                bps * 86_400 * 365 * 3,
                5_522_580_000,
                100_000_000_000,
            ];
            for daa_score in samples {
                let reference = if daa_score < untouched.deflationary_phase_daa_score {
                    untouched.pre_deflationary_phase_base_subsidy
                } else {
                    untouched.curve_subsidy(daa_score).max(untouched.tail_subsidy(daa_score))
                };
                assert_eq!(untouched.calc_block_subsidy(daa_score), reference, "{network_id} legacy subsidy at {daa_score}");
                assert_eq!(attached.calc_block_subsidy(daa_score), reference, "{network_id} default subsidy at {daa_score}");

                let build = |cbm: &CoinbaseManager| {
                    cbm.expected_coinbase_transaction(
                        daa_score,
                        miner_data.clone(),
                        &ghostdag_data,
                        &mergeset_rewards,
                        &non_daa,
                        [3u8; 32],
                        daa_score.saturating_sub(1),
                        0,
                    )
                    .unwrap()
                };
                let (expected, actual) = (build(&untouched), build(&attached));
                assert_eq!(actual.tx, expected.tx, "{network_id} default coinbase at {daa_score}");
                assert_eq!((actual.has_red_reward, actual.dev_accrued), (expected.has_red_reward, expected.dev_accrued));
            }
        }
    }

    /// With the correction attached on a test-only Simnet copy: the payload subsidy follows
    /// the schedule from the activation score, the stub selects 90/10, red and non-DAA
    /// sources keep their legacy treatment, the coinbase conserves value and nothing is
    /// deferred even when legacy dev-fee accrual is active.
    #[test]
    fn finite_emission_activated_coinbase_conserves_subsidy_and_pays_the_developer() {
        use crate::processes::emission_candidate::{PRIMARY_SLOTS, TOTAL_SLOTS, subsidy_kazmi};
        use kaspa_hashes::Hash;
        use std::sync::Arc;

        const ACTIVATION: u64 = 100;
        let developer = ScriptPublicKey::new(0, scriptvec![0xde, 0x01]);
        let community = ScriptPublicKey::new(0, scriptvec![0xc0, 0x02]);
        let mut params = SIMNET_PARAMS.clone();
        params.dev_fee_accrual_activation = ForkActivation::always();
        params.finite_emission = FiniteEmissionParams {
            activation_daa_score: Some(ACTIVATION),
            developer_destination: Some(developer.clone()),
            community_destination: Some(community.clone()),
            slot_rule: RewardSlotRule::DaaScore,
        };
        let cbm = create_manager(&params);
        let legacy = create_manager_without_finite_emission(&params);

        assert_eq!(cbm.calc_block_subsidy(ACTIVATION - 1), legacy.calc_block_subsidy(ACTIVATION - 1));
        for slot in [0, 1, 1_499, 1_500, PRIMARY_SLOTS - 1, PRIMARY_SLOTS, TOTAL_SLOTS - 1, TOTAL_SLOTS] {
            assert_eq!(cbm.calc_block_subsidy(ACTIVATION + slot), subsidy_kazmi(slot), "slot {slot}");
        }
        assert_eq!(cbm.calc_block_subsidy(ACTIVATION + TOTAL_SLOTS), 0);

        let blue = Hash::from_bytes([7u8; 32]);
        let red = Hash::from_bytes([8u8; 32]);
        let late_red = Hash::from_bytes([9u8; 32]);
        let blue_script = ScriptPublicKey::new(0, scriptvec![9, 9, 9]);
        let miner_script = ScriptPublicKey::new(0, scriptvec![1, 2, 3]);
        let (blue_subsidy, red_subsidy, late_subsidy) = (1_234_567_891u64, 999_999_999u64, 555u64);
        let ghostdag_data = GhostdagData {
            mergeset_blues: Arc::new(vec![blue]),
            mergeset_reds: Arc::new(vec![red, late_red]),
            blue_score: 9,
            ..Default::default()
        };
        let mut mergeset_rewards: BlockHashMap<BlockRewardData> = Default::default();
        mergeset_rewards.insert(blue, BlockRewardData::new(blue_subsidy, 13, blue_script.clone()));
        mergeset_rewards.insert(red, BlockRewardData::new(red_subsidy, 7, ScriptPublicKey::new(0, scriptvec![8, 8])));
        mergeset_rewards.insert(late_red, BlockRewardData::new(late_subsidy, 5, ScriptPublicKey::new(0, scriptvec![6])));
        let mut non_daa: BlockHashSet = Default::default();
        non_daa.insert(late_red);

        let build = |daa_score: u64, dev_accrued_parent: u64| {
            cbm.expected_coinbase_transaction(
                daa_score,
                MinerData::new(miner_script.clone(), vec![]),
                &ghostdag_data,
                &mergeset_rewards,
                &non_daa,
                [0u8; 32],
                daa_score - 1,
                dev_accrued_parent,
            )
        };

        // Units 1_500 and 1_501 both pay 90/10: the first by the bootstrap rule and the
        // second because the KRN stub reports that none is registered.
        for daa_score in [ACTIVATION, ACTIVATION + 1_499, ACTIVATION + 1_500, ACTIVATION + 10_000] {
            let template = build(daa_score, 0).unwrap();
            let outputs = &template.tx.outputs;
            let developer_share = blue_subsidy / 10 + red_subsidy / 10;
            assert_eq!(outputs.len(), 3, "blue, red reward and developer at {daa_score}");
            assert_eq!(outputs[0], TransactionOutput::new(blue_subsidy - blue_subsidy / 10 + 13, blue_script.clone()));
            assert_eq!(outputs[1], TransactionOutput::new(red_subsidy - red_subsidy / 10 + 7 + 5, miner_script.clone()));
            assert_eq!(outputs[2], TransactionOutput::new(developer_share, developer.clone()));
            assert!(outputs.iter().all(|output| output.script_public_key != community));
            let paid: u64 = outputs.iter().map(|output| output.value).sum();
            assert_eq!(paid, blue_subsidy + red_subsidy + 13 + 7 + 5, "the split neither mints nor burns");
            assert!(template.has_red_reward);
            assert_eq!(template.dev_accrued, 0, "nothing is deferred");
            let payload = cbm.deserialize_coinbase_payload(&template.tx.payload).unwrap();
            assert_eq!(payload.subsidy, subsidy_kazmi(daa_score - ACTIVATION));

            let settlement = CoinbaseManager::reconcile_settlement(&template, &ghostdag_data, &mergeset_rewards, &non_daa, 0).unwrap();
            assert_eq!((settlement.new_subsidy, settlement.paid_subsidy), (blue_subsidy + red_subsidy, blue_subsidy + red_subsidy));
            assert_eq!((settlement.recycled_fees, settlement.deferred_after), (25, 0));
            let context = CoinbaseClaimContext {
                settlement_block: Hash::from_bytes([1u8; 32]),
                selected_index: 1,
                daa_score,
                deferred_before: 0,
            };
            let batch = cbm.attribute_settlement_claims(&template, &ghostdag_data, &mergeset_rewards, &non_daa, context).unwrap();
            assert!(batch.claims.iter().all(|claim| claim.minted == claim.paid), "no claim is deferred");
            assert!(batch.deferred_payout.is_none());
        }

        // A legacy accrued balance has no settlement rule under the finite schedule.
        assert!(matches!(build(ACTIVATION + 1, 1), Err(CoinbaseError::FiniteEmissionLegacyAccrualCarried(1))));
        // Before activation the legacy builder still runs.
        assert!(build(ACTIVATION - 1, 0).is_ok());

        // Fail closed: an active schedule without its fixed destinations is rejected.
        for (developer_destination, community_destination) in [(None, Some(community.clone())), (Some(developer.clone()), None)] {
            let invalid = FiniteEmissionParams {
                activation_daa_score: Some(ACTIVATION),
                developer_destination,
                community_destination,
                slot_rule: RewardSlotRule::DaaScore,
            };
            let result = create_manager_without_finite_emission(&params).with_finite_emission(invalid);
            assert!(matches!(result, Err(CoinbaseError::FiniteEmissionDestinationMissing(_))));
        }
    }

    fn ordinal_test_krn_state(unit: u64) -> KrnRewardState {
        // Units divisible by 3: Standard Mode with zero eligible KRNs (KCF); otherwise the
        // winner alternates between two KRN reward scripts by unit parity.
        if unit.is_multiple_of(3) {
            KrnRewardState::AllOffline
        } else if unit % 2 == 1 {
            KrnRewardState::Eligible(ScriptPublicKey::new(0, scriptvec![0xaa, 1]))
        } else {
            KrnRewardState::Eligible(ScriptPublicKey::new(0, scriptvec![0xbb, 2]))
        }
    }

    fn ordinal_params(base_blue_score: u64) -> Params {
        let mut params = SIMNET_PARAMS.clone();
        params.finite_emission = FiniteEmissionParams {
            activation_daa_score: Some(0),
            developer_destination: Some(ScriptPublicKey::new(0, scriptvec![0xde, 0x01])),
            community_destination: Some(ScriptPublicKey::new(0, scriptvec![0xc0, 0x02])),
            slot_rule: RewardSlotRule::MergesetBlueOrdinal { base_blue_score },
        };
        params
    }

    #[test]
    fn reward_accounting_disabled_payload_subsidy_is_legacy_on_every_network() {
        for network_id in NetworkId::iter() {
            let params: Params = network_id.into();
            let cbm = create_manager(&params);
            for daa_score in [0, 1, 1_000, params.deflationary_phase_daa_score, u32::MAX as u64] {
                for blue_score in [0, daa_score / 2, daa_score] {
                    assert_eq!(cbm.calc_payload_subsidy(daa_score, blue_score), cbm.calc_block_subsidy(daa_score), "{network_id}");
                }
            }
        }
    }

    #[test]
    fn reward_accounting_ordinal_coinbase_splits_each_blue_by_its_own_unit() {
        use crate::processes::emission_candidate::subsidy_kazmi;
        use kaspa_hashes::Hash;
        use std::sync::Arc;

        let params = ordinal_params(0);
        let fe = params.finite_emission.clone();
        let (developer, community) = (fe.developer_destination.clone().unwrap(), fe.community_destination.clone().unwrap());
        let krn_b = ScriptPublicKey::new(0, scriptvec![0xbb, 2]);
        let cbm = create_manager(&params).with_krn_state_source(ordinal_test_krn_state);

        let blues: Vec<Hash> = (0..7u64).map(|i| Hash::from_u64_word(100 + i)).collect();
        let red = Hash::from_u64_word(999);
        let mut rewards: BlockHashMap<BlockRewardData> = Default::default();
        for (i, blue) in blues.iter().enumerate() {
            // Payload subsidies are deliberately bogus: the ordinal rule must ignore them.
            rewards.insert(*blue, BlockRewardData::new(1, i as u64 * 3, ScriptPublicKey::new(0, scriptvec![0x10, i as u8])));
        }
        rewards.insert(red, BlockRewardData::new(u64::MAX / 2, 7, ScriptPublicKey::new(0, scriptvec![0x99])));
        let miner_script = ScriptPublicKey::new(0, scriptvec![1, 2, 3]);
        let non_daa = BlockHashSet::default();
        let fees: u64 = (0..7u64).map(|i| i * 3).sum::<u64>() + 7;

        // Case A: ordinals 1498..=1504 straddle the bootstrap boundary; the settled unit 1504
        // selects KRN B. Case B: ordinals 1497..=1503; settled unit 1503 has zero eligible KRNs,
        // so the 8% goes to the KASCADE Community Fund.
        for (blue_score, eight_to) in [(1_505u64, krn_b.clone()), (1_504u64, community.clone())] {
            let ghostdag_data = GhostdagData {
                mergeset_blues: Arc::new(blues.clone()),
                mergeset_reds: Arc::new(vec![red]),
                blue_score,
                ..Default::default()
            };
            let build = |gd: &GhostdagData, rw: &BlockHashMap<BlockRewardData>, accrued: u64| {
                cbm.expected_coinbase_transaction(
                    7,
                    MinerData::new(miner_script.clone(), vec![]),
                    gd,
                    rw,
                    &non_daa,
                    [0u8; 32],
                    6,
                    accrued,
                )
            };
            let template = build(&ghostdag_data, &rewards, 0).unwrap();

            // Independent expectation, written out per unit.
            let (mut dev, mut eight_total, mut minted) = (0u64, 0u64, 0u64);
            let mut expected = vec![];
            let first_unit = blue_score - 7;
            for (i, unit) in (first_unit..blue_score).enumerate() {
                let s = subsidy_kazmi(unit - 1);
                minted += s;
                let (d, eight) = if unit <= 1_500 { (s / 10, 0) } else { (s * 2 / 100, s * 8 / 100) };
                dev += d;
                eight_total += eight;
                expected
                    .push(TransactionOutput::new(s - d - eight + i as u64 * 3, ScriptPublicKey::new(0, scriptvec![0x10, i as u8])));
            }
            expected.push(TransactionOutput::new(7, miner_script.clone())); // red: fees only, no subsidy
            expected.push(TransactionOutput::new(dev, developer.clone()));
            expected.push(TransactionOutput::new(eight_total, eight_to.clone()));
            assert!(eight_total > 0);
            assert_eq!(template.tx.outputs, expected, "blue_score {blue_score}");
            assert!(template.tx.outputs.len() as u64 <= params.ghostdag_k() as u64 + 4);
            assert!(template.has_red_reward);
            assert_eq!(template.dev_accrued, 0);
            let paid: u64 = template.tx.outputs.iter().map(|o| o.value).sum();
            assert_eq!(paid, minted + fees, "exact conservation: subsidy + fees, nothing minted for the red");
            let payload = cbm.deserialize_coinbase_payload(&template.tx.payload).unwrap();
            assert_eq!(payload.subsidy, subsidy_kazmi(blue_score - 1), "payload declares the subsidy of ordinal blue_score");

            // Settlement attribution reconciles against the ordinal amounts, not payload subsidies.
            let context =
                CoinbaseClaimContext { settlement_block: Hash::from_u64_word(1), selected_index: 1, daa_score: 7, deferred_before: 0 };
            let batch = cbm.attribute_settlement_claims(&template, &ghostdag_data, &rewards, &non_daa, context).unwrap();
            assert_eq!(batch.settlement.new_subsidy, minted);
            assert_eq!(batch.settlement.paid_subsidy, minted);
            assert!(batch.claims.iter().all(|claim| claim.minted == claim.paid));
            assert_eq!(batch.claims.iter().find(|claim| claim.reward_source == red).unwrap().minted, 0, "reds mint nothing");
            assert!(batch.deferred_payout.is_none());

            // Fail closed on inconsistent inputs.
            let mut missing = rewards.clone();
            missing.remove(&blues[3]);
            assert!(matches!(build(&ghostdag_data, &missing, 0), Err(CoinbaseError::RewardDataMissing(_))));
            let underflow = GhostdagData { blue_score: 3, ..ghostdag_data.clone() };
            assert!(matches!(build(&underflow, &rewards, 0), Err(CoinbaseError::RewardOrdinalUnderflow(7, 3))));
            assert!(matches!(build(&ghostdag_data, &rewards, 5), Err(CoinbaseError::FiniteEmissionLegacyAccrualCarried(5))));
            // A tampered template no longer reconciles.
            let mut tampered = build(&ghostdag_data, &rewards, 0).unwrap();
            tampered.tx.outputs[0].value += 1;
            assert!(cbm.attribute_settlement_claims(&tampered, &ghostdag_data, &rewards, &non_daa, context).is_none());
        }
    }

    #[test]
    fn reward_accounting_ordinal_base_and_final_slot_boundaries() {
        use crate::processes::emission_candidate::{TOTAL_SLOTS, subsidy_kazmi};
        use kaspa_hashes::Hash;
        use std::sync::Arc;

        let miner_script = ScriptPublicKey::new(0, scriptvec![1]);
        let blue_script = ScriptPublicKey::new(0, scriptvec![2]);
        let blue = Hash::from_u64_word(5);
        let mut rewards: BlockHashMap<BlockRewardData> = Default::default();
        rewards.insert(blue, BlockRewardData::new(0, 0, blue_script.clone()));
        let non_daa = BlockHashSet::default();
        let outputs_for = |base: u64, blue_score: u64| {
            let cbm = create_manager(&ordinal_params(base));
            let gd = GhostdagData { mergeset_blues: Arc::new(vec![blue]), blue_score, ..Default::default() };
            cbm.expected_coinbase_transaction(1, MinerData::new(miner_script.clone(), vec![]), &gd, &rewards, &non_daa, [0; 32], 0, 0)
                .unwrap()
                .tx
                .outputs
        };
        // The base block (ordinal == base) and anything before it are unpaid.
        assert!(outputs_for(0, 1).is_empty(), "genesis/base ordinal 0 owns unit 0, unpaid");
        assert!(outputs_for(50, 41).is_empty(), "pre-base ordinal is unpaid");
        // The first paid unit takes slot 0.
        let first = outputs_for(50, 52);
        assert_eq!(first.iter().map(|o| o.value).sum::<u64>(), subsidy_kazmi(0));
        // The final unit pays the last slot; the next pays nothing (cap saturation).
        let last = outputs_for(0, TOTAL_SLOTS + 1);
        assert_eq!(last.iter().map(|o| o.value).sum::<u64>(), subsidy_kazmi(TOTAL_SLOTS - 1));
        assert!(subsidy_kazmi(TOTAL_SLOTS - 1) > 0);
        assert!(outputs_for(0, TOTAL_SLOTS + 2).is_empty(), "no subsidy after the 29B schedule is exhausted");
        assert!(outputs_for(0, u64::MAX).is_empty());
        // Payload subsidy follows the same unit mapping.
        let cbm = create_manager(&ordinal_params(0));
        assert_eq!(cbm.calc_payload_subsidy(1, 1), subsidy_kazmi(0));
        assert_eq!(cbm.calc_payload_subsidy(1, 0), 0);
        assert_eq!(cbm.calc_payload_subsidy(1, TOTAL_SLOTS + 1), 0);
    }

    /// Build the manager exactly as `consensus/services.rs` does.
    fn create_manager(params: &Params) -> CoinbaseManager {
        create_manager_without_finite_emission(params).with_finite_emission(params.finite_emission.clone()).unwrap()
    }

    fn create_manager_without_finite_emission(params: &Params) -> CoinbaseManager {
        CoinbaseManager::new(
            params.coinbase_payload_script_public_key_max_len,
            params.max_coinbase_payload_len,
            params.deflationary_phase_daa_score,
            params.pre_deflationary_phase_base_subsidy,
            params.bps_history(),
            params.toccata_activation,
            params.dev_fee_permille,
            params.dev_fee_recipient,
            params.dev_fee_accrual_activation,
            params.dev_fee_payout_interval,
        )
    }

    /// Return a CoinbaseManager with legacy golang 1 BPS properties
    fn create_legacy_manager() -> CoinbaseManager {
        CoinbaseManager::new(
            150,
            204,
            15778800 - 259200,
            50000000000,
            ForkedParam::new_const(1),
            ForkActivation::never(),
            0,
            None,
            ForkActivation::never(),
            1_000,
        )
    }
}
