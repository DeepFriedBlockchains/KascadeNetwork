//! Independent (non-author) review of H-2 V2 on PR #178 head 3bccd04. Findings:
//! `docs/development/PHASE6_H2_V2_INDEPENDENT_REVIEW_2026-12-10.md`.
//!
//! Tests named `v2r_*` that are `#[ignore]`d assert the required behaviour and
//! FAIL on 3bccd04. Run with `--include-ignored` to reproduce.

use super::*;
use crate::model::stores::simnet_issuance_replay::{DbSimnetIssuanceReplayStore, SimnetIssuanceReplayRecord};

fn record_key(block: Hash) -> Vec<u8> {
    let mut key = vec![kaspa_database::registry::DatabaseStorePrefixes::KascadeSimnetIssuanceReplay as u8];
    key.extend_from_slice(&block.as_bytes());
    key
}

/// V2R-1. A decodable bit flip in the SINK's settlement record (state intact).
/// Validation correctly detects a local fault. But the audit has no child field
/// at the sink to decide between the stored state and the state recomputed from
/// the record, and it prefers the recomputed one: it "repairs" the authentic
/// state into the corrupted one. The node then disqualifies the honest child
/// permanently. Required: an ambiguous sink is re-derived from block data or
/// refused, never resolved in favour of the record.
#[tokio::test]
#[ignore = "V2R-1: no longer overwrites (the audit now refuses to start, see v2_refuses_unsettleable_sink_history_and_templates_on_local_faults); still open: re-deriving the sink record from block data so the node recovers without a resync"]
async fn v2r1_sink_record_bit_flip_is_not_promoted_over_the_authentic_state() {
    let config = base_config(|_| {});
    let directory = kaspa_database::utils::get_kaspa_tempdir();
    let db = ConnBuilder::default().with_files_limit(10).with_db_path(directory.path().to_owned()).build().unwrap();
    let (sender, _notifications) = async_channel::unbounded();
    let node = TestConsensus::with_db(db.clone(), &v2(&config), sender);
    let node_workers = node.init();
    let mut witness = Witness::new(&config);
    mine(&node, &mut witness, &[], 6).await;
    let sink = node.get_sink();
    let records = DbSimnetIssuanceReplayStore::new(db.clone());
    let original = records.get(sink).unwrap().unwrap();
    let mut claims: Vec<_> = original.claims(sink).collect();
    claims[0].minted += 7; // one flipped bit's worth of damage, still decodable
    let damaged = SimnetIssuanceReplayRecord::from_attributed(
        sink,
        original.selected_parent,
        original.selected_index,
        &claims,
        original.release(sink).as_ref(),
    )
    .unwrap();
    let mut batch = rocksdb::WriteBatch::default();
    records.insert_batch(&mut batch, sink, damaged).unwrap();
    db.write(batch).unwrap();

    // Validation sees a local fault (good): it would fail-stop, not judge the child.
    assert!(node.virtual_processor.simnet_issuance_v2_parent_check_for_test(sink).is_err());
    // The startup audit then runs.
    let report = node.virtual_processor.audit_and_repair_simnet_issuance_states(1_000).unwrap();
    // Every healthy node accepts the honest child of the sink.
    let honest_child = witness.forge(sink, 61_000, witness.field(sink));
    assert_eq!(
        node.virtual_processor.simnet_issuance_state_for_test(sink),
        Some(witness.states[&sink]),
        "audit replaced the authentic sink state: {report:?}"
    );
    assert_eq!(submit(&node, &honest_child).await, StatusUTXOValid);
    node.shutdown(node_workers);
    witness.shutdown();
}

/// V2R-2. An undecodable SINK settlement record. The audit keeps the (authentic)
/// stored state and reports nothing actionable, but never rewrites records, so
/// the next validation fails-stop again: a crash loop with no recovery short of a
/// full resync, although the record is re-derivable from the sink's block data.
#[tokio::test]
async fn v2r2_undecodable_sink_record_is_repaired_or_refused_by_the_audit() {
    let config = base_config(|_| {});
    let directory = kaspa_database::utils::get_kaspa_tempdir();
    let db = ConnBuilder::default().with_files_limit(10).with_db_path(directory.path().to_owned()).build().unwrap();
    let (sender, _notifications) = async_channel::unbounded();
    let node = TestConsensus::with_db(db.clone(), &v2(&config), sender);
    let node_workers = node.init();
    let mut witness = Witness::new(&config);
    mine(&node, &mut witness, &[], 6).await;
    let sink = node.get_sink();
    db.put(record_key(sink), [0xba, 0xd0]).unwrap();
    assert!(node.virtual_processor.simnet_issuance_v2_parent_check_for_test(sink).is_err());
    let report = node.virtual_processor.audit_and_repair_simnet_issuance_states(1_000).unwrap();
    // Acceptable outcomes: the audit refuses (node will not start), or after it the
    // next block can be validated without another fail-stop.
    if report.unrecoverable.is_none() {
        assert_eq!(
            node.virtual_processor.simnet_issuance_v2_parent_check_for_test(sink),
            Ok(()),
            "audit passed ({report:?}) but the next validation will fail-stop again"
        );
    }
    node.shutdown(node_workers);
    witness.shutdown();
}

async fn pruned_v2_node(directory: &std::path::Path) -> (Config, TestConsensus, Vec<std::thread::JoinHandle<()>>, Witness) {
    let config = base_config(|params| {
        params.blockrate.finality_depth = 3;
        params.blockrate.pruning_depth = 12;
    });
    let db = ConnBuilder::default().with_files_limit(10).with_db_path(directory.to_owned()).build().unwrap();
    let (sender, _notifications) = async_channel::unbounded();
    let node = TestConsensus::with_db(db, &v2(&config), sender);
    let node_workers = node.init();
    let mut witness = Witness::new(&config);
    let blocks = mine(&node, &mut witness, &[], 150).await;
    node.wait_for_pruning_to_settle(std::time::Duration::from_secs(120));
    assert!(node.get_block(blocks[0].hash()).is_err(), "early bodies must actually be pruned");
    (config, node, node_workers, witness)
}

/// An ordinary non-archival V2 node restarts after real pruning and keeps
/// validating (passes on 3bccd04, but see V2R-3 for why).
#[tokio::test]
async fn v2r_pruned_node_restarts_and_keeps_validating() {
    let directory = kaspa_database::utils::get_kaspa_tempdir();
    let (config, node, node_workers, mut witness) = pruned_v2_node(directory.path()).await;
    node.shutdown(node_workers);
    drop(node);
    let db = ConnBuilder::default().with_files_limit(10).with_db_path(directory.path().to_owned()).build().unwrap();
    let (sender, _notifications) = async_channel::unbounded();
    let reopened = TestConsensus::with_db(db, &v2(&config).to_builder().skip_adding_genesis().build(), sender);
    let reopened_workers = reopened.init();
    mine(&reopened, &mut witness, &[], 3).await;
    reopened.shutdown(reopened_workers);
    witness.shutdown();
}

/// V2R-3. The startup audit is meant to cover `max(2 * finality, 64)` chain blocks.
/// On a pruned node the bodies below the pruning point are gone, so no child
/// field anchors the window start and the anchor search walks back to GENESIS:
/// every restart replays the whole chain. It only works because states and
/// records are never pruned; once they are (listed as V2 follow-up), a pruned
/// node will refuse to start. With real Simnet params 2 * finality (864k blocks
/// at 10 BPS) exceeds the pruning depth, so this hits every pruned node.
#[tokio::test]
async fn v2r3_startup_audit_stays_within_its_window_on_a_pruned_node() {
    let directory = kaspa_database::utils::get_kaspa_tempdir();
    let (_config, node, node_workers, witness) = pruned_v2_node(directory.path()).await;
    let window = 64; // max(2 * finality_depth, 64), as in Consensus::new
    let report = node.virtual_processor.audit_and_repair_simnet_issuance_states(window).unwrap();
    assert!(report.unrecoverable.is_none(), "{report:?}");
    assert!(
        report.checked <= window + 1,
        "audit checked {} blocks from index {} for a window of {window}",
        report.checked,
        report.start_index
    );
    node.shutdown(node_workers);
    witness.shutdown();
}

/// V2R-8. A fresh pruned node that stops after importing its pruning point (and
/// even after importing the pruning point's V2 state) but before any block above
/// the pruning point is resolved must be able to restart. After the import the
/// selected chain is re-based at the pruning point (index 0, `consensus/mod.rs`
/// `init_with_pruning_point`), so the sink IS the pruning point and has no child
/// field yet. The startup audit then finds no anchor at the floor and refuses to
/// start ("resync"), which a fresh node cannot do without deleting its database.
/// Simulated here by re-basing a V2 node's selected chain and pruning point store
/// exactly as the import leaves them.
#[tokio::test]
async fn v2r8_restart_between_pruning_point_import_and_first_body_does_not_refuse_to_start() {
    use crate::model::stores::{
        pruning::DbPruningStore,
        selected_chain::{DbSelectedChainStore, SelectedChainStore},
    };
    use kaspa_database::prelude::CachePolicy;
    let config = base_config(|_| {});
    let directory = kaspa_database::utils::get_kaspa_tempdir();
    let open_db = || ConnBuilder::default().with_files_limit(10).with_db_path(directory.path().to_owned()).build().unwrap();
    let (sender, _notifications) = async_channel::unbounded();
    let node = TestConsensus::with_db(open_db(), &v2(&config), sender);
    let node_workers = node.init();
    let mut witness = Witness::new(&config);
    let blocks = mine(&node, &mut witness, &[], 10).await;
    let pp = blocks[5].hash();
    assert!(node.virtual_processor.simnet_issuance_state_for_test(pp).is_some(), "pruning point holds its (imported) state");
    node.shutdown(node_workers);
    drop(node);
    {
        let db = open_db();
        let mut batch = rocksdb::WriteBatch::default();
        DbSelectedChainStore::new(db.clone(), CachePolicy::Empty).init_with_pruning_point(&mut batch, pp).unwrap();
        DbPruningStore::new(db.clone()).set_batch(&mut batch, pp, 1).unwrap();
        db.write(batch).unwrap();
    }
    let reopen = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        let (sender, _notifications) = async_channel::unbounded();
        TestConsensus::with_db(open_db(), &v2(&config).to_builder().skip_adding_genesis().build(), sender)
    }));
    let message = reopen.err().map(|payload| payload.downcast_ref::<String>().cloned().unwrap_or_default());
    assert!(
        !message.as_deref().unwrap_or_default().contains("H-2 V2 issuance state cannot be recovered"),
        "refused to start with the sink at the imported pruning point: {message:?}"
    );
    witness.shutdown();
}

/// V2R-8, second half (author's test): the same re-based restart, but the pruning
/// point's state was never imported. The node must start, and mark the
/// pruning-point import incomplete so the next IBD fetches the state again.
#[tokio::test]
async fn v2r8_restart_without_the_pruning_point_state_marks_the_import_incomplete() {
    use crate::model::stores::{
        pruning::DbPruningStore,
        selected_chain::{DbSelectedChainStore, SelectedChainStore},
    };
    use kaspa_database::prelude::CachePolicy;
    let config = base_config(|_| {});
    let directory = kaspa_database::utils::get_kaspa_tempdir();
    let open_db = || ConnBuilder::default().with_files_limit(10).with_db_path(directory.path().to_owned()).build().unwrap();
    let (sender, _notifications) = async_channel::unbounded();
    let node = TestConsensus::with_db(open_db(), &v2(&config), sender);
    let node_workers = node.init();
    let mut witness = Witness::new(&config);
    let blocks = mine(&node, &mut witness, &[], 10).await;
    let pp = blocks[5].hash();
    node.shutdown(node_workers);
    drop(node);
    {
        let db = open_db();
        let mut batch = rocksdb::WriteBatch::default();
        DbSelectedChainStore::new(db.clone(), CachePolicy::Empty).init_with_pruning_point(&mut batch, pp).unwrap();
        DbPruningStore::new(db.clone()).set_batch(&mut batch, pp, 1).unwrap();
        let mut key = vec![kaspa_database::registry::DatabaseStorePrefixes::KascadeSimnetIssuanceStateV2 as u8];
        key.extend_from_slice(&pp.as_bytes());
        batch.delete(key);
        db.write(batch).unwrap();
    }
    let (sender, _notifications) = async_channel::unbounded();
    let reopened = TestConsensus::with_db(open_db(), &v2(&config).to_builder().skip_adding_genesis().build(), sender);
    let report = reopened.virtual_processor.audit_and_repair_simnet_issuance_states(1_000).unwrap();
    assert!(report.pruning_point_import_incomplete && report.unrecoverable.is_none(), "{report:?}");
    let stable = reopened.is_pruning_utxoset_stable();
    assert!(!stable, "the next IBD must re-import the pruning point");
    witness.shutdown();
}
