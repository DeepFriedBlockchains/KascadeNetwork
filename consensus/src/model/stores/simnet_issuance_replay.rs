//! Owner decision H-2 (isolated Simnet only): per-chain-block issuance replay records.
//!
//! When the Simnet issuance commitment rule is enabled, every chain block whose
//! UTXO state is committed also stores the issuance claims and developer release
//! that its own coinbase settled, attributed locally from the validated mergeset.
//! A later selected child that carries an issuance commitment field is checked
//! against a checkpoint re-derived from these records along its own selected
//! chain. Nothing here is read or written on any other network.

use kaspa_consensus_core::{
    BlockHasher,
    issuance_checkpoint::{DeveloperPayoutRelease, IssuanceClaim},
};
use kaspa_database::prelude::{BatchDbWriter, CachePolicy, CachedDbAccess, DB, StoreError, StoreResult};
use kaspa_database::registry::DatabaseStorePrefixes;
use kaspa_hashes::Hash;
use kaspa_utils::mem_size::MemSizeEstimator;
use rocksdb::WriteBatch;
use serde::{Deserialize, Serialize};
use std::sync::Arc;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
struct StoredClaim {
    reward_source: Hash,
    minted: u64,
    paid: u64,
}

/// Locally attributed settlement of one chain block. The settlement block is the
/// record's key and the selected index is its position on its own selected chain.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SimnetIssuanceReplayRecord {
    pub selected_index: u64,
    /// Stored so replay never depends on GHOSTDAG data that pruning may delete.
    pub selected_parent: Hash,
    claims: Vec<StoredClaim>,
    release: Option<u64>,
}

impl MemSizeEstimator for SimnetIssuanceReplayRecord {}

impl SimnetIssuanceReplayRecord {
    /// Build from a locally attributed batch. Every claim and the release must
    /// belong to `settlement_block` at `selected_index`, otherwise the batch is
    /// not this block's own settlement and is refused.
    pub fn from_attributed(
        settlement_block: Hash,
        selected_parent: Hash,
        selected_index: u64,
        claims: &[IssuanceClaim],
        release: Option<&DeveloperPayoutRelease>,
    ) -> Option<Self> {
        let owned = |block: Hash, index: u64| block == settlement_block && index == selected_index;
        if !claims.iter().all(|claim| owned(claim.settlement_block, claim.selected_index)) {
            return None;
        }
        if release.is_some_and(|release| !owned(release.settlement_block, release.selected_index) || release.amount == 0) {
            return None;
        }
        Some(Self {
            selected_index,
            selected_parent,
            claims: claims
                .iter()
                .map(|claim| StoredClaim { reward_source: claim.reward_source, minted: claim.minted, paid: claim.paid })
                .collect(),
            release: release.map(|release| release.amount),
        })
    }

    pub fn claims(&self, settlement_block: Hash) -> impl Iterator<Item = IssuanceClaim> + '_ {
        self.claims.iter().map(move |claim| IssuanceClaim {
            reward_source: claim.reward_source,
            settlement_block,
            selected_index: self.selected_index,
            minted: claim.minted,
            paid: claim.paid,
        })
    }

    pub fn release(&self, settlement_block: Hash) -> Option<DeveloperPayoutRelease> {
        self.release.map(|amount| DeveloperPayoutRelease { settlement_block, selected_index: self.selected_index, amount })
    }
}

/// Block-hash keyed records under a dedicated prefix. Uncached: reads happen only
/// when a block carries an issuance field, and only on Simnet with the rule enabled.
#[derive(Clone)]
pub struct DbSimnetIssuanceReplayStore {
    access: CachedDbAccess<Hash, SimnetIssuanceReplayRecord, BlockHasher>,
}

impl DbSimnetIssuanceReplayStore {
    pub fn new(db: Arc<DB>) -> Self {
        Self { access: CachedDbAccess::new(db, CachePolicy::Empty, DatabaseStorePrefixes::KascadeSimnetIssuanceReplay.into()) }
    }

    /// `None` means the block was never attributed locally (rule off, imported
    /// below a pruning point, or a settlement that could not be attributed).
    pub fn get(&self, block: Hash) -> StoreResult<Option<SimnetIssuanceReplayRecord>> {
        match self.access.read(block) {
            Ok(record) => Ok(Some(record)),
            Err(StoreError::KeyNotFound(_)) => Ok(None),
            Err(error) => Err(error),
        }
    }

    pub fn insert_batch(&self, batch: &mut WriteBatch, block: Hash, record: SimnetIssuanceReplayRecord) -> StoreResult<()> {
        self.access.write(BatchDbWriter::new(batch), block, record)
    }

    /// Deleting an absent key is not an error.
    pub fn delete_batch(&self, batch: &mut WriteBatch, block: Hash) -> StoreResult<()> {
        self.access.delete(BatchDbWriter::new(batch), block)
    }
}

/// Owner decision H-2 V2: one incremental issuance state per locally validated
/// chain block, keyed by block hash. Read for the selected parent of every block
/// validated while the V2 rule is active. Uncached, so on-disk corruption is
/// always observed.
#[derive(Clone)]
pub struct DbSimnetIssuanceStateStore {
    access: CachedDbAccess<Hash, crate::processes::incremental_issuance_state::IncrementalIssuanceState, BlockHasher>,
}

impl DbSimnetIssuanceStateStore {
    pub fn new(db: Arc<DB>) -> Self {
        Self { access: CachedDbAccess::new(db, CachePolicy::Empty, DatabaseStorePrefixes::KascadeSimnetIssuanceStateV2.into()) }
    }

    pub fn get(&self, block: Hash) -> StoreResult<Option<crate::processes::incremental_issuance_state::IncrementalIssuanceState>> {
        match self.access.read(block) {
            Ok(state) => Ok(Some(state)),
            Err(StoreError::KeyNotFound(_)) => Ok(None),
            Err(error) => Err(error),
        }
    }

    pub fn insert_batch(
        &self,
        batch: &mut WriteBatch,
        block: Hash,
        state: crate::processes::incremental_issuance_state::IncrementalIssuanceState,
    ) -> StoreResult<()> {
        self.access.write(BatchDbWriter::new(batch), block, state)
    }

    /// Deleting an absent key is not an error.
    pub fn delete_batch(&self, batch: &mut WriteBatch, block: Hash) -> StoreResult<()> {
        self.access.delete(BatchDbWriter::new(batch), block)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use kaspa_database::{create_temp_db, prelude::ConnBuilder};

    fn claim(source: u64, block: Hash, index: u64) -> IssuanceClaim {
        IssuanceClaim {
            reward_source: Hash::from_u64_word(source),
            settlement_block: block,
            selected_index: index,
            minted: 10,
            paid: 9,
        }
    }

    #[test]
    fn record_refuses_foreign_claims_and_round_trips() {
        let block = Hash::from_u64_word(7);
        let other = Hash::from_u64_word(8);
        let release = DeveloperPayoutRelease { settlement_block: block, selected_index: 3, amount: 5 };
        assert!(SimnetIssuanceReplayRecord::from_attributed(block, other, 3, &[claim(1, other, 3)], None).is_none());
        assert!(SimnetIssuanceReplayRecord::from_attributed(block, other, 3, &[claim(1, block, 4)], None).is_none());
        let foreign_release = DeveloperPayoutRelease { settlement_block: other, ..release };
        assert!(SimnetIssuanceReplayRecord::from_attributed(block, other, 3, &[], Some(&foreign_release)).is_none());
        let zero_release = DeveloperPayoutRelease { amount: 0, ..release };
        assert!(SimnetIssuanceReplayRecord::from_attributed(block, other, 3, &[], Some(&zero_release)).is_none());

        let claims = [claim(1, block, 3), claim(2, block, 3)];
        let record = SimnetIssuanceReplayRecord::from_attributed(block, other, 3, &claims, Some(&release)).unwrap();
        assert_eq!(record.claims(block).collect::<Vec<_>>(), claims);
        assert_eq!(record.release(block), Some(release));

        let (_lifetime, db) = create_temp_db!(ConnBuilder::default().with_files_limit(10));
        let store = DbSimnetIssuanceReplayStore::new(db.clone());
        assert_eq!(store.get(block).unwrap(), None);
        let mut batch = WriteBatch::default();
        store.insert_batch(&mut batch, block, record.clone()).unwrap();
        db.write(batch).unwrap();
        assert_eq!(DbSimnetIssuanceReplayStore::new(db).get(block).unwrap(), Some(record));
    }
}
