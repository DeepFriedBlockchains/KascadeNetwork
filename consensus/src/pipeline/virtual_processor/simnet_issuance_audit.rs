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
    model::stores::{block_transactions::BlockTransactionsStoreReader, selected_chain::SelectedChainStoreReader},
    processes::incremental_issuance_state::{IncrementalIssuanceState, parse_state_field},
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
    /// The sink's state could not be checked against a child field.
    pub sink_unverified: bool,
    /// First block whose state cannot be recovered locally.
    pub unrecoverable: Option<(Hash, String)>,
}

impl VirtualStateProcessor {
    /// Field carried by the coinbase of `block`, if its body is still present.
    fn simnet_issuance_v2_carried_field(&self, block: Hash) -> Option<Hash> {
        let txs = self.block_transactions_store.get(block).ok()?;
        let payload = self.coinbase_manager.deserialize_coinbase_payload(&txs.first()?.payload).ok()?;
        parse_state_field(payload.miner_data.extra_data).ok()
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
        // commitment equals the field in its chain child.
        let mut start = tip_index.saturating_sub(window);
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
                _ if start == 0 => {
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
            let chosen = match authentic {
                Some(field) => {
                    if stored.is_some_and(|state| state.commitment() == field) {
                        if recomputed.is_none_or(|state| state.commitment() != field) {
                            report.inconsistent_records.push(block);
                        }
                        stored
                    } else if recomputed.is_some_and(|state| state.commitment() == field) {
                        recomputed
                    } else {
                        report.unrecoverable = Some((block, "neither stored nor recomputed state matches the chain".into()));
                        break;
                    }
                }
                None => {
                    if stored != recomputed {
                        report.sink_unverified = true;
                    }
                    recomputed.or(stored)
                }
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
