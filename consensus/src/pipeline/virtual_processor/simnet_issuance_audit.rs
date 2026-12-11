//! Owner decision H-2 V2 (isolated Simnet only): detect and repair corrupted
//! incremental issuance states.
//!
//! Authority, strongest first:
//! 1. The V2 field in a chain block's coinbase. It was checked when the block was
//!    validated and is bound to proof of work through the header merkle root.
//! 2. A state recomputed from an authenticated parent state plus the block's
//!    stored settlement record.
//! 3. The stored state.
//!
//! The audit walks the selected chain over a bounded window ending at the sink.
//! For each block it keeps the candidate (stored or recomputed) whose commitment
//! equals the field in the next chain block. A stored state that loses is
//! rewritten. If neither candidate matches, the state cannot be recovered locally
//! and the node must resync. At the sink there is no child field yet, so a
//! conflict there is repaired from the record and reported as unverified.
//!
//! Limits: only selected-chain states are audited. States of side-branch blocks
//! are not, and a block already disqualified because of a corrupted parent state
//! stays disqualified (statuses are permanent); that needs a resync.

use super::VirtualStateProcessor;
use crate::{
    model::stores::{
        block_transactions::BlockTransactionsStoreReader, daa::DaaStoreReader, ghostdag::GhostdagStoreReader,
        headers::HeaderStoreReader, selected_chain::SelectedChainStoreReader, simnet_issuance_replay::SimnetIssuanceReplayRecord,
    },
    processes::{
        coinbase::CoinbaseClaimContext,
        incremental_issuance_state::{IncrementalIssuanceState, parse_state_field},
    },
};
use kaspa_consensus_core::constants::MAX_SOMPI;
use kaspa_database::prelude::StoreResult;
use kaspa_hashes::Hash;
use rocksdb::WriteBatch;

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct IssuanceAuditReport {
    /// Selected-chain index where authenticated checking started.
    pub start_index: u64,
    pub checked: u64,
    /// Blocks whose stored state was missing or wrong and was rewritten.
    pub repaired: Vec<Hash>,
    /// Blocks whose stored state is authentic but whose settlement record is not.
    pub inconsistent_records: Vec<Hash>,
    /// Blocks whose settlement record was missing, undecodable or wrong and was
    /// rewritten from a re-derivation over the block's own validated data.
    pub rederived_records: Vec<Hash>,
    /// The sink's state could not be checked against a child field.
    pub sink_unverified: bool,
    /// First block whose state cannot be recovered locally.
    pub unrecoverable: Option<(Hash, String)>,
    /// Nothing lies above an imported pruning point and its issuance state is
    /// missing: the pruning-point UTXO set was marked unstable so IBD redoes it.
    pub pruning_point_import_incomplete: bool,
}

impl VirtualStateProcessor {
    /// Field carried by the coinbase of `block`, if its body is still present.
    pub(super) fn simnet_issuance_v2_carried_field(&self, block: Hash) -> Option<Hash> {
        let txs = self.block_transactions_store.get(block).ok()?;
        let payload = self.coinbase_manager.deserialize_coinbase_payload(&txs.first()?.payload).ok()?;
        parse_state_field(payload.miner_data.extra_data).ok()
    }

    /// Re-derive the settlement record of chain block `block` (selected parent
    /// `parent`, whose authenticated state is `parent_state`) from the block's own
    /// validated data, and the state it yields. Used when the stored record is
    /// missing, undecodable or wrong (review finding V2R-1/V2R-2).
    ///
    /// Inputs, all written when the block was validated: the block's coinbase body
    /// (bound to its header merkle root), its GHOSTDAG data and non-DAA mergeset,
    /// the subsidy in each merged block's coinbase payload (the same source
    /// validation uses), the block's DAA score, and the consensus developer accrual
    /// before and after it. Mergeset fees are not needed: see
    /// `CoinbaseManager::rederive_settlement_claims`. The coinbase must carry the
    /// commitment of `parent_state`, so a wrong parent state cannot be used.
    pub(super) fn rederive_simnet_issuance_v2_record(
        &self,
        block: Hash,
        parent: Hash,
        parent_state: &IncrementalIssuanceState,
    ) -> Option<(SimnetIssuanceReplayRecord, IncrementalIssuanceState)> {
        if parent_state.tip != parent || self.simnet_issuance_v2_carried_field(block)? != parent_state.commitment() {
            return None;
        }
        let ghostdag_data = self.ghostdag_store.get_data(block).ok()?;
        if ghostdag_data.selected_parent != parent {
            return None;
        }
        let coinbase_total_paid = self
            .block_transactions_store
            .get(block)
            .ok()?
            .first()?
            .outputs
            .iter()
            .try_fold(0u64, |sum, output| sum.checked_add(output.value))?;
        let mergeset_non_daa = self.daa_excluded_store.get_mergeset_non_daa(block).ok()?;
        let subsidy_of = |source: &Hash| {
            let txs = self.block_transactions_store.get(*source).ok()?;
            Some(self.coinbase_manager.deserialize_coinbase_payload(&txs.first()?.payload).ok()?.subsidy)
        };
        let selected_index = parent_state.selected_index.checked_add(1)?;
        let context = CoinbaseClaimContext {
            settlement_block: block,
            selected_index,
            daa_score: self.headers_store.get_daa_score(block).ok()?,
            deferred_before: self.shielded_state_manager.dev_accrued_at(parent).ok()?,
        };
        let deferred_after = self.shielded_state_manager.dev_accrued_at(block).ok()?;
        let attributed = self.coinbase_manager.rederive_settlement_claims(
            coinbase_total_paid,
            &ghostdag_data,
            subsidy_of,
            &mergeset_non_daa,
            context,
            deferred_after,
        )?;
        let state = parent_state.apply(block, &attributed.claims, attributed.deferred_payout.as_ref(), MAX_SOMPI).ok()?;
        if state.deferred != deferred_after {
            return None;
        }
        let record = SimnetIssuanceReplayRecord::from_attributed(
            block,
            parent,
            selected_index,
            &attributed.claims,
            attributed.deferred_payout.as_ref(),
        )?;
        Some((record, state))
    }

    /// Whether every stored child body of `pruning_point` that selects it carries
    /// `state`'s commitment. Vacuously true when no such body is stored yet.
    fn pruning_point_children_carry(&self, pruning_point: Hash, state: &IncrementalIssuanceState) -> bool {
        use crate::model::stores::relations::RelationsStoreReader;
        let Ok(children) = self.relations_service.get_children(pruning_point) else { return true };
        let commitment = state.commitment();
        children.read().iter().all(|child| {
            self.ghostdag_store.get_selected_parent(*child).ok() != Some(pruning_point)
                || self.simnet_issuance_v2_carried_field(*child).is_none_or(|field| field == commitment)
        })
    }

    /// Audit and repair the V2 states of the last `window` selected-chain blocks
    /// (extended backwards until an authenticated anchor is found). No-op when the
    /// V2 rule is off.
    pub fn audit_and_repair_simnet_issuance_states(&self, window: u64) -> StoreResult<IssuanceAuditReport> {
        let mut report = IssuanceAuditReport::default();
        if !self.simnet_issuance_v2 {
            return Ok(report);
        }
        let selected = self.selected_chain_store.read();
        // A fresh database has no selected chain yet: nothing to audit.
        let Ok((tip_index, _)) = selected.get_tip() else {
            return Ok(report);
        };
        let chain = |index: u64| selected.get_by_index(index);

        // Find an authenticated anchor: genesis, or a stored state whose
        // commitment equals the field in its chain child. States below the pruning
        // point are pruned (and so is the selected chain there), so the search
        // never goes below it: the pruning point's state is the last possible anchor.
        let floor = {
            use crate::model::stores::pruning::PruningStoreReader;
            let pruning_point = self.pruning_point_store.read().pruning_point()?;
            selected.get_by_hash(pruning_point).unwrap_or(0).min(tip_index)
        };
        let mut start = tip_index.saturating_sub(window).max(floor);
        // Right after a pruning-point import (fresh pruned IBD) the selected chain is
        // re-based at the pruning point and nothing above it is resolved yet, so its
        // state has no child field to be checked against. An imported state was
        // authenticated by the import itself, so a present, well-formed one is
        // accepted. If it is absent (a restart between the UTXO import and the state
        // import), the pruning-point import is marked incomplete so the next IBD
        // fetches both again, instead of refusing to start (review finding V2R-8).
        // A present state is also checked against every child body already stored
        // whose selected parent is the pruning point: any disagreement means the
        // stored state is not the one the import authenticated, so it is fetched
        // and authenticated again (non-destructive) rather than trusted.
        let pruning_point = chain(floor)?;
        if floor == tip_index && pruning_point != self.genesis.hash {
            report.start_index = floor;
            match self.simnet_issuance_state_store.get(pruning_point).ok().flatten() {
                Some(state)
                    if state.tip == pruning_point
                        && state.network_id == self.genesis.hash
                        && self.pruning_point_children_carry(pruning_point, &state) => {}
                _ => {
                    let mut batch = WriteBatch::default();
                    self.pruning_meta_stores.write().set_pruning_utxoset_stable_flag(&mut batch, false)?;
                    self.db.write(batch)?;
                    report.pruning_point_import_incomplete = true;
                }
            }
            return Ok(report);
        }
        let mut anchor = None;
        while anchor.is_none() {
            let block = chain(start)?;
            if block == self.genesis.hash {
                anchor = Some(IncrementalIssuanceState::genesis(self.genesis.hash));
                break;
            }
            let stored = self.simnet_issuance_state_store.get(block).ok().flatten();
            let child_field = if start < tip_index { self.simnet_issuance_v2_carried_field(chain(start + 1)?) } else { None };
            match (stored, child_field) {
                (Some(state), Some(field)) if state.tip == block && state.commitment() == field => anchor = Some(state),
                _ if start <= floor => {
                    report.unrecoverable = Some((block, "no authenticated issuance state anchor".into()));
                    return Ok(report);
                }
                _ => start -= 1,
            }
        }
        report.start_index = start;
        let mut previous = anchor.unwrap();

        let mut batch = WriteBatch::default();
        for index in start + 1..=tip_index {
            let block = chain(index)?;
            let parent = chain(index - 1)?;
            report.checked += 1;
            let stored = self.simnet_issuance_state_store.get(block).ok().flatten().filter(|state| state.tip == block);
            let recomputed = self.simnet_issuance_replay_store.get(block).ok().flatten().and_then(|record| {
                (record.selected_parent == parent && record.selected_index == previous.selected_index + 1)
                    .then(|| {
                        let claims: Vec<_> = record.claims(block).collect();
                        previous.apply(block, &claims, record.release(block).as_ref(), MAX_SOMPI).ok()
                    })
                    .flatten()
            });
            let authentic = if index < tip_index { self.simnet_issuance_v2_carried_field(chain(index + 1)?) } else { None };
            // Re-derivation from the block's own validated data; each path below
            // calls it at most once, and only when the stored record is not enough.
            let rederive = || self.rederive_simnet_issuance_v2_record(block, parent, &previous);
            let chosen = match authentic {
                Some(field) => {
                    if stored.is_some_and(|state| state.commitment() == field) {
                        if recomputed.is_none_or(|state| state.commitment() != field) {
                            match rederive() {
                                Some((record, state)) if state.commitment() == field => {
                                    self.simnet_issuance_replay_store.insert_batch(&mut batch, block, record)?;
                                    report.rederived_records.push(block);
                                }
                                _ => report.inconsistent_records.push(block),
                            }
                        }
                        stored
                    } else if recomputed.is_some_and(|state| state.commitment() == field) {
                        recomputed
                    } else if let Some((record, state)) = rederive().filter(|(_, state)| state.commitment() == field) {
                        self.simnet_issuance_replay_store.insert_batch(&mut batch, block, record)?;
                        report.rederived_records.push(block);
                        Some(state)
                    } else {
                        report.unrecoverable =
                            Some((block, "neither stored, recomputed nor re-derived state matches the chain".into()));
                        break;
                    }
                }
                // The sink has no child field yet. Its child's validation needs a
                // usable record and a state reproducible from it. The authority is
                // the re-derivation from the sink's own validated block data
                // (V2R-1/V2R-2): it must agree with every other source that is
                // usable, and the record is rewritten from it when the stored one
                // does not reproduce the state. If it cannot be computed, the old
                // rule applies: a stored/recomputed agreement is accepted, and a
                // disagreement is resolved only by the consensus dev accrual. Any
                // remaining ambiguity is refused (resync) rather than guessed.
                None => match (stored, recomputed, rederive()) {
                    (stored, recomputed, Some((record, state))) => {
                        let agrees = |other: Option<IncrementalIssuanceState>| other.is_none_or(|other| other == state);
                        if stored.is_some() && recomputed.is_some() && stored == recomputed && stored != Some(state) {
                            report.unrecoverable =
                                Some((block, "sink state and record agree with each other but not with the sink's block data".into()));
                            break;
                        }
                        if !agrees(stored) && !agrees(recomputed) {
                            report.unrecoverable =
                                Some((block, "neither the sink state nor its record agrees with the sink's block data".into()));
                            break;
                        }
                        if recomputed != Some(state) {
                            self.simnet_issuance_replay_store.insert_batch(&mut batch, block, record)?;
                            report.rederived_records.push(block);
                        }
                        // Only the re-derivation vouches for the state: nothing
                        // independent of the local block data agreed with it.
                        if stored != Some(state) && recomputed != Some(state) {
                            report.sink_unverified = true;
                        }
                        Some(state)
                    }
                    (_, None, None) => {
                        report.unrecoverable = Some((block, "settlement record of the sink is missing or unusable".into()));
                        break;
                    }
                    (Some(stored), Some(recomputed), None) if stored == recomputed => Some(recomputed),
                    (stored, Some(recomputed), None) => {
                        let accrued = self.shielded_state_manager.dev_accrued_at(block).ok();
                        let matches = |state: &IncrementalIssuanceState| Some(state.deferred) == accrued;
                        if matches(&recomputed) && stored.is_none_or(|state| !matches(&state)) {
                            report.sink_unverified = true;
                            Some(recomputed)
                        } else {
                            report.unrecoverable = Some((
                                block,
                                "sink state and settlement record disagree and consensus dev accrual does not single out the record"
                                    .into(),
                            ));
                            break;
                        }
                    }
                },
            };
            let Some(chosen) = chosen else {
                report.unrecoverable = Some((block, "no usable state".into()));
                break;
            };
            if stored != Some(chosen) {
                self.simnet_issuance_state_store.insert_batch(&mut batch, block, chosen)?;
                report.repaired.push(block);
            }
            previous = chosen;
        }
        drop(selected);
        self.db.write(batch)?;
        Ok(report)
    }
}

/// Why a peer-supplied pruning-point issuance state was refused.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ImportedStateError {
    RuleInactive,
    WrongContext(String),
    UnauthenticatedChild(String),
    CommitmentMismatch,
    Conservation(String),
    AboveScheduleBound { minted: u64, bound: u64 },
}

impl VirtualStateProcessor {
    /// Owner decision H-2 V2: install a peer-supplied issuance state for this node's
    /// pruning point, as a fresh pruned receiver would.
    ///
    /// Nothing from the peer is trusted as such:
    /// - `child` must be the PoW-authenticated selected child of the pruning point
    ///   already in this node's header chain, its body must match the header merkle
    ///   root, and it must lie on this node's headers-selected chain;
    /// - its coinbase V2 field must equal the state's commitment;
    /// - the state must name this network and pruning point, conserve exactly
    ///   (`paid + deferred == minted`, cap `MAX_SOMPI`), and stay within the
    ///   subsidy-schedule bound at the pruning point's DAA score.
    ///
    /// What remains assumed: the honest-majority PoW assumption behind the field,
    /// exactly as for the header UTXO commitment. A heavier chain whose miners
    /// commit a wrong state within the schedule bound would be accepted. Genesis
    /// replay (the qualification cohort) is the only fully independent check.
    pub fn import_simnet_issuance_v2_state(
        &self,
        state: IncrementalIssuanceState,
        child: &kaspa_consensus_core::block::Block,
    ) -> Result<(), ImportedStateError> {
        use crate::model::{
            services::reachability::ReachabilityService,
            stores::{headers::HeaderStoreReader, headers_selected_tip::HeadersSelectedTipStoreReader, pruning::PruningStoreReader},
        };
        if !self.simnet_issuance_v2 {
            return Err(ImportedStateError::RuleInactive);
        }
        let pruning_point =
            self.pruning_point_store.read().pruning_point().map_err(|e| ImportedStateError::WrongContext(e.to_string()))?;
        if state.network_id != self.genesis.hash || state.tip != pruning_point {
            return Err(ImportedStateError::WrongContext("state does not name this network's pruning point".into()));
        }
        let coinbase = self.authenticated_pruning_point_child_coinbase(pruning_point, child)?;
        let headers_tip =
            self.headers_selected_tip_store.read().get().map_err(|e| ImportedStateError::UnauthenticatedChild(e.to_string()))?;
        if !self.reachability_service.is_chain_ancestor_of(child.hash(), headers_tip.hash) {
            return Err(ImportedStateError::UnauthenticatedChild("child is not on the headers-selected chain".into()));
        }
        let payload = self
            .coinbase_manager
            .deserialize_coinbase_payload(&coinbase.payload)
            .map_err(|e| ImportedStateError::UnauthenticatedChild(format!("{e:?}")))?;
        let carried = parse_state_field(payload.miner_data.extra_data)
            .map_err(|e| ImportedStateError::UnauthenticatedChild(format!("{e:?}")))?;
        if state.minted > MAX_SOMPI || state.paid.checked_add(state.deferred) != Some(state.minted) || state.paid > state.minted {
            return Err(ImportedStateError::Conservation(format!("{state:?}")));
        }
        // Each DAA-counted block is rewarded at most once and the subsidy schedule
        // never exceeds its value at score 0, so `(daa + 1) * subsidy(0)` bounds
        // issuance at the pruning point. Loose, but needs no history.
        let daa = self.headers_store.get_daa_score(pruning_point).map_err(|e| ImportedStateError::WrongContext(e.to_string()))?;
        let bound = (daa + 1).saturating_mul(self.coinbase_manager.calc_block_subsidy(0)).min(MAX_SOMPI);
        if state.minted > bound || state.claim_count > daa + 1 {
            return Err(ImportedStateError::AboveScheduleBound { minted: state.minted, bound });
        }
        if carried != state.commitment() {
            return Err(ImportedStateError::CommitmentMismatch);
        }
        let mut batch = WriteBatch::default();
        self.simnet_issuance_state_store
            .insert_batch(&mut batch, pruning_point, state)
            .map_err(|e| ImportedStateError::WrongContext(e.to_string()))?;
        self.db.write(batch).map_err(|e| ImportedStateError::WrongContext(e.to_string()))?;
        Ok(())
    }

    pub fn simnet_issuance_v2_active(&self) -> bool {
        self.simnet_issuance_v2
    }

    /// Encoded form of this node's issuance state of `block` for transfer to a peer.
    pub fn simnet_issuance_v2_state_encoded(&self, block: Hash) -> Option<Vec<u8>> {
        if !self.simnet_issuance_v2 {
            return None;
        }
        let state = self.simnet_issuance_state_store.get(block).ok().flatten()?;
        bincode::serialize(&state).ok()
    }

    /// Decode a peer-supplied state (strictly: exact length, no trailing bytes) and
    /// import it with [`Self::import_simnet_issuance_v2_state`].
    pub fn import_simnet_issuance_v2_state_encoded(
        &self,
        encoded: &[u8],
        child: &kaspa_consensus_core::block::Block,
    ) -> Result<(), String> {
        let state: IncrementalIssuanceState = bincode::deserialize(encoded).map_err(|e| format!("undecodable issuance state: {e}"))?;
        if bincode::serialized_size(&state).ok() != Some(encoded.len() as u64) {
            return Err("issuance state encoding has trailing bytes".into());
        }
        self.import_simnet_issuance_v2_state(state, child).map_err(|e| format!("{e:?}"))
    }

    /// `child` must be the locally stored, PoW-checked header's block: same hash,
    /// selecting `pruning_point`, with a first coinbase and a body that matches the
    /// header's merkle root. Mirrors the shielded import's child authentication.
    fn authenticated_pruning_point_child_coinbase<'a>(
        &self,
        pruning_point: Hash,
        child: &'a kaspa_consensus_core::block::Block,
    ) -> Result<&'a kaspa_consensus_core::tx::Transaction, ImportedStateError> {
        use crate::model::stores::{ghostdag::GhostdagStoreReader, headers::HeaderStoreReader};
        use kaspa_consensus_core::{hashing, merkle::calc_hash_merkle_root};
        let unauthenticated = |reason: String| ImportedStateError::UnauthenticatedChild(reason);
        let trusted = child.hash();
        let header = self.headers_store.get_header(trusted).map_err(|e| unauthenticated(format!("no local header: {e}")))?;
        if trusted == pruning_point
            || header.hash != trusted
            || hashing::header::hash(&header) != trusted
            || hashing::header::hash(&child.header) != trusted
        {
            return Err(unauthenticated("child does not match the authenticated header".into()));
        }
        if self.ghostdag_store.get_selected_parent(trusted).map_err(|e| unauthenticated(e.to_string()))? != pruning_point {
            return Err(unauthenticated("child does not select the pruning point".into()));
        }
        let coinbase = child
            .transactions
            .first()
            .filter(|tx| tx.is_coinbase())
            .ok_or_else(|| unauthenticated("child has no first coinbase".into()))?;
        if calc_hash_merkle_root(child.transactions.iter()) != header.hash_merkle_root {
            return Err(unauthenticated("child body does not match the authenticated header".into()));
        }
        Ok(coinbase)
    }
}

#[cfg(test)]
impl VirtualStateProcessor {
    /// Re-derive `block`'s record and state from its validated data and its
    /// selected parent's stored state (tests compare it with what validation wrote).
    pub(crate) fn simnet_issuance_v2_rederive_for_test(
        &self,
        block: Hash,
    ) -> Option<(SimnetIssuanceReplayRecord, IncrementalIssuanceState)> {
        use crate::model::stores::ghostdag::GhostdagStoreReader;
        let parent = self.ghostdag_store.get_selected_parent(block).ok()?;
        let parent_state = if parent == self.genesis.hash {
            IncrementalIssuanceState::genesis(self.genesis.hash)
        } else {
            self.simnet_issuance_state_store.get(parent).ok().flatten()?
        };
        self.rederive_simnet_issuance_v2_record(block, parent, &parent_state)
    }
}

#[cfg(test)]
impl VirtualStateProcessor {
    pub(crate) fn simnet_issuance_record_overwrite_for_test(&self, block: Hash, record: SimnetIssuanceReplayRecord) {
        let mut batch = WriteBatch::default();
        self.simnet_issuance_replay_store.insert_batch(&mut batch, block, record).unwrap();
        self.db.write(batch).unwrap();
    }
}
