//! Owner decision H-2 V2 (approved 2026-12-10): Simnet exercises for mandatory
//! incremental issuance-state commitments.
//!
//! Roles:
//! - `node`: V2 rule on. Mines its own blocks (the template inserts the field)
//!   and validates everything it receives.
//! - `witness`: rule off. Replays the same blocks, attributes each settlement from
//!   its own validated virtual state and derives the expected states with the
//!   model, independently of the node's stores. It also builds forged blocks,
//!   since with the rule off it copies miner extra data verbatim.

use super::test_consensus::TestConsensus;
use crate::processes::{
    coinbase::CoinbaseClaimContext,
    incremental_issuance_state::{ISSUANCE_STATE_FIELD_SIZE, IncrementalIssuanceState, encode_state_field},
};
use kaspa_addresses::{Address, Prefix, Version};
use kaspa_consensus_core::{
    api::ConsensusApi,
    block::Block,
    blockhash,
    blockstatus::{
        BlockStatus,
        BlockStatus::{StatusDisqualifiedFromChain, StatusUTXOValid},
    },
    coinbase::{CoinbaseTransactionTemplate, MinerData},
    config::{Config, ConfigBuilder, params::Params, params::SIMNET_PARAMS},
    constants::MAX_SOMPI,
    issuance_checkpoint::IssuanceCommitmentField,
};
use kaspa_database::prelude::ConnBuilder;
use kaspa_hashes::Hash;
use kaspa_txscript::pay_to_address_script;
use std::collections::HashMap;

fn base_config(edit: impl Fn(&mut Params)) -> Config {
    ConfigBuilder::new(SIMNET_PARAMS.clone())
        .edit_consensus_params(|params| {
            params.blockrate.coinbase_maturity = 2;
            params.skip_proof_of_work = true;
            edit(params);
        })
        .build()
}

fn v2(config: &Config) -> Config {
    config.to_builder().enable_simnet_issuance_v2_rule().build()
}

fn miner(extra_data: Vec<u8>) -> MinerData {
    let key = secp256k1::Keypair::from_seckey_slice(secp256k1::SECP256K1, &[9; 32]).unwrap();
    let address = Address::new(Prefix::Simnet, Version::PubKey, &key.x_only_public_key().0.serialize());
    MinerData::new(pay_to_address_script(&address), extra_data)
}

fn build(builder: &TestConsensus, parents: Vec<Hash>, index: u64, nonce: u64, extra: Vec<u8>) -> Block {
    let mut block = builder.build_utxo_valid_block_with_parents(blockhash::NONE, parents, miner(extra), vec![]);
    block.header.timestamp = builder.params().genesis.timestamp + index * builder.params().target_time_per_block();
    block.header.nonce = nonce;
    block.header.finalize();
    block.to_immutable()
}

async fn submit(consensus: &TestConsensus, block: &Block) -> BlockStatus {
    consensus.validate_and_insert_block(block.clone()).virtual_state_task.await.unwrap();
    consensus.get_block_status(block.hash()).unwrap()
}

/// Independent expected states, derived on the rule-off witness.
struct Witness {
    consensus: TestConsensus,
    workers: Vec<std::thread::JoinHandle<()>>,
    states: HashMap<Hash, IncrementalIssuanceState>,
}

impl Witness {
    fn new(config: &Config) -> Self {
        let consensus = TestConsensus::new(config);
        let workers = consensus.init();
        let genesis = config.genesis.hash;
        Self { consensus, workers, states: HashMap::from([(genesis, IncrementalIssuanceState::genesis(genesis))]) }
    }

    /// Insert a block that extends the witness's selected tip and derive its state.
    async fn extend(&mut self, block: &Block) -> IncrementalIssuanceState {
        let pending = self.consensus.lkg_virtual_state.load_full();
        let parent = pending.ghostdag_data.selected_parent;
        let parent_state = self.states[&parent];
        assert_eq!(submit(&self.consensus, block).await, StatusUTXOValid);
        assert_eq!(self.consensus.get_sink(), block.hash());
        let dev_accrued = self.consensus.virtual_processor.dev_accrued_at_for_test(block.hash());
        let coinbase = CoinbaseTransactionTemplate { tx: block.transactions[0].clone(), has_red_reward: false, dev_accrued };
        let context = CoinbaseClaimContext {
            settlement_block: block.hash(),
            selected_index: parent_state.selected_index + 1,
            daa_score: block.header.daa_score,
            deferred_before: self.consensus.virtual_processor.dev_accrued_at_for_test(parent),
        };
        let attributed = self
            .consensus
            .services
            .coinbase_manager
            .attribute_settlement_claims(
                &coinbase,
                &pending.ghostdag_data,
                &pending.mergeset_rewards,
                &pending.mergeset_non_daa,
                context,
            )
            .unwrap();
        let state = parent_state.apply(block.hash(), &attributed.claims, attributed.deferred_payout.as_ref(), MAX_SOMPI).unwrap();
        assert_eq!(state.deferred, dev_accrued, "witness: deferred liability equals consensus dev accrual");
        self.states.insert(block.hash(), state);
        state
    }

    fn field(&self, block: Hash) -> Vec<u8> {
        encode_state_field(&self.states[&block]).to_vec()
    }

    /// A child of `parent` with exactly `extra` as miner extra data.
    fn forge(&self, parent: Hash, nonce: u64, extra: Vec<u8>) -> Block {
        let index = self.states[&parent].selected_index + 1;
        build(&self.consensus, vec![parent], index, nonce, extra)
    }

    fn shutdown(self) {
        self.consensus.shutdown(self.workers);
    }
}

/// Mine `count` blocks on the V2 node and mirror them to the witness and to
/// every other receiver. Returns the new blocks.
async fn mine(node: &TestConsensus, witness: &mut Witness, receivers: &[&TestConsensus], count: usize) -> Vec<Block> {
    let mut blocks = Vec::new();
    for _ in 0..count {
        let parent = node.get_sink();
        let index = witness.states[&parent].selected_index + 1;
        let block = build(node, vec![parent], index, index, b"v2-miner".to_vec());
        assert_eq!(submit(node, &block).await, StatusUTXOValid, "V2 node accepts its own template");
        let expected = witness.field(parent);
        assert!(block.transactions[0].payload.windows(ISSUANCE_STATE_FIELD_SIZE).any(|w| w == expected.as_slice()));
        witness.extend(&block).await;
        for receiver in receivers {
            assert_eq!(submit(receiver, &block).await, StatusUTXOValid);
        }
        blocks.push(block);
    }
    blocks
}

#[tokio::test]
async fn v2_rejects_every_bad_commitment_and_accepts_the_exact_one() {
    let config = base_config(|_| {});
    let node = TestConsensus::new(&v2(&config));
    let node_workers = node.init();
    assert!(node.virtual_processor.simnet_issuance_v2_active());
    let mut witness = Witness::new(&config);
    mine(&node, &mut witness, &[], 5).await;
    let tip = node.get_sink();
    let tip_state = witness.states[&tip];
    assert!(tip_state.minted > 0 && tip_state.paid == tip_state.minted);
    let honest = witness.field(tip);

    let mut inflated = tip_state;
    inflated.minted += 1;
    inflated.deferred += 1;
    let parent_of_tip = node.get_block(tip).unwrap().header.direct_parents()[0];
    let v1_field = IssuanceCommitmentField::from_checkpoint(
        &kaspa_consensus_core::issuance_checkpoint::IssuanceCheckpoint::derive_from_claims(
            config.genesis.hash,
            config.genesis.hash,
            MAX_SOMPI,
            &[config.genesis.hash],
            &[],
        )
        .unwrap(),
    )
    .encode()
    .to_vec();
    let mut unknown_version = honest.clone();
    unknown_version[0] = 3;
    let mut shifted = vec![0u8];
    shifted.extend_from_slice(&honest);
    let cases: Vec<(&str, Vec<u8>)> = vec![
        ("missing", vec![]),
        ("missing (one byte)", vec![2]),
        ("malformed (truncated)", honest[..ISSUANCE_STATE_FIELD_SIZE - 1].to_vec()),
        ("unsupported (v1 field)", v1_field),
        ("unsupported (version 3)", unknown_version),
        ("unsupported (shifted)", shifted),
        ("unsupported (user agent)", b"kaspad/2.0 simnet".to_vec()),
        ("forged (balanced inflation)", encode_state_field(&inflated).to_vec()),
        ("stale (grandparent state)", witness.field(parent_of_tip)),
        ("zero digest", {
            let mut z = vec![0u8; ISSUANCE_STATE_FIELD_SIZE];
            z[0] = 2;
            z
        }),
    ];
    for (nonce, (case, extra)) in cases.into_iter().enumerate() {
        let forged = witness.forge(tip, 10_000 + nonce as u64, extra);
        assert_eq!(submit(&node, &forged).await, StatusDisqualifiedFromChain, "{case} must be rejected");
        assert_eq!(node.get_sink(), tip, "{case} must not move the sink");
    }

    // The exact field, built by the rule-off witness rather than the node's template,
    // with miner bytes after it, is accepted.
    let mut exact = honest;
    exact.extend_from_slice(b"any miner bytes");
    let accepted = witness.forge(tip, 20_000, exact);
    assert_eq!(submit(&node, &accepted).await, StatusUTXOValid);
    assert_eq!(node.get_sink(), accepted.hash());
    node.shutdown(node_workers);
    witness.shutdown();
}

#[tokio::test]
async fn v2_state_follows_reorganization_and_survives_restart() {
    let config = base_config(|_| {});
    let directory = kaspa_database::utils::get_kaspa_tempdir();
    let open_db = || ConnBuilder::default().with_files_limit(10).with_db_path(directory.path().to_owned()).build().unwrap();
    let (sender, _notifications) = async_channel::unbounded();
    let receiver = TestConsensus::with_db(open_db(), &v2(&config), sender);
    let receiver_workers = receiver.init();

    // Shared prefix, then branch A from the first node and a longer branch B from a second.
    let node_a = TestConsensus::new(&v2(&config));
    let workers_a = node_a.init();
    let mut witness_a = Witness::new(&config);
    let shared = mine(&node_a, &mut witness_a, &[&receiver], 3).await;
    let node_b = TestConsensus::new(&v2(&config));
    let workers_b = node_b.init();
    let mut witness_b = Witness::new(&config);
    for block in &shared {
        assert_eq!(submit(&node_b, block).await, StatusUTXOValid);
        witness_b.extend(block).await;
    }
    let branch_a = mine(&node_a, &mut witness_a, &[&receiver], 2).await;
    assert_eq!(receiver.get_sink(), branch_a[1].hash());
    let branch_b = mine(&node_b, &mut witness_b, &[], 4).await;
    for block in &branch_b {
        assert!(submit(&receiver, block).await.has_block_body());
    }
    assert_eq!(receiver.get_sink(), branch_b[3].hash(), "receiver reorganized onto the heavier branch");

    // A's commitment on B's tip is rejected; B's exact commitment is accepted.
    let copied = witness_b.forge(branch_b[3].hash(), 30_000, witness_a.field(branch_a[1].hash()));
    assert_eq!(submit(&receiver, &copied).await, StatusDisqualifiedFromChain);

    receiver.shutdown(receiver_workers);
    drop(receiver);
    let (sender, _notifications) = async_channel::unbounded();
    let reopened = TestConsensus::with_db(open_db(), &v2(&config).to_builder().skip_adding_genesis().build(), sender);
    let reopened_workers = reopened.init();
    assert_eq!(reopened.get_sink(), branch_b[3].hash());
    let forged_after_restart = witness_b.forge(branch_b[3].hash(), 30_001, witness_b.field(branch_b[2].hash()));
    assert_eq!(submit(&reopened, &forged_after_restart).await, StatusDisqualifiedFromChain);
    mine(&node_b, &mut witness_b, &[&reopened], 2).await;
    // A later child of branch A, validated now, still uses A's own stored state.
    let a_child = mine(&node_a, &mut witness_a, &[], 1).await;
    assert!(submit(&reopened, &a_child[0]).await.has_block_body());

    reopened.shutdown(reopened_workers);
    node_a.shutdown(workers_a);
    node_b.shutdown(workers_b);
    witness_a.shutdown();
    witness_b.shutdown();
}

#[tokio::test]
async fn v2_needs_no_history_walk_and_survives_real_pruning() {
    let config = base_config(|params| {
        params.blockrate.finality_depth = 3;
        params.blockrate.pruning_depth = 12;
    });
    let directory = kaspa_database::utils::get_kaspa_tempdir();
    let db = ConnBuilder::default().with_files_limit(10).with_db_path(directory.path().to_owned()).build().unwrap();
    let (sender, _notifications) = async_channel::unbounded();
    let node = TestConsensus::with_db(db.clone(), &v2(&config), sender);
    let node_workers = node.init();
    let mut witness = Witness::new(&config);
    let blocks = mine(&node, &mut witness, &[], 60).await;
    node.wait_for_pruning_to_settle(std::time::Duration::from_secs(120));
    assert!(node.get_block(blocks[0].hash()).is_err(), "early bodies must actually be pruned");

    // Delete every settlement record and state except the last two blocks': V2
    // validation needs only the parent's state and record (one-step check), never
    // the history below it.
    let records = kaspa_database::registry::DatabaseStorePrefixes::KascadeSimnetIssuanceReplay as u8;
    let states = kaspa_database::registry::DatabaseStorePrefixes::KascadeSimnetIssuanceStateV2 as u8;
    let mut batch = rocksdb::WriteBatch::default();
    for block in &blocks[..58] {
        for prefix in [records, states] {
            let mut key = vec![prefix];
            key.extend_from_slice(&block.hash().as_bytes());
            batch.delete(key);
        }
    }
    db.write(batch).unwrap();
    assert!(
        crate::model::stores::simnet_issuance_replay::DbSimnetIssuanceReplayStore::new(db.clone())
            .get(blocks[57].hash())
            .unwrap()
            .is_none()
    );
    let tip = node.get_sink();
    let mut inflated = witness.states[&tip];
    inflated.paid += 1;
    inflated.minted += 1;
    assert_eq!(submit(&node, &witness.forge(tip, 40_000, encode_state_field(&inflated).to_vec())).await, StatusDisqualifiedFromChain);
    mine(&node, &mut witness, &[], 3).await;
    let final_state = witness.states[&node.get_sink()];
    assert!(final_state.minted <= MAX_SOMPI && final_state.paid + final_state.deferred == final_state.minted);
    node.shutdown(node_workers);
    witness.shutdown();
}

/// Issuance history below the pruning point is deleted by the pruning processor,
/// and the node keeps validating: through a reorganization right above the
/// pruning point, through a pruning-point move after it, and across a restart
/// whose startup audit must anchor at the pruning point (nothing below it is left).
///
/// A reorganization cannot reach below the pruning point: reorgs are bounded by
/// `finality_depth`, which is smaller than `pruning_depth`. The deepest case that
/// can occur, a fork close to the pruning point right after it moved, is tested.
#[tokio::test]
async fn v2_prunes_history_below_the_pruning_point_and_survives_reorg_and_restart() {
    let config = base_config(|params| {
        params.blockrate.finality_depth = 3;
        params.blockrate.pruning_depth = 12;
    });
    let directory = kaspa_database::utils::get_kaspa_tempdir();
    let open_db = || ConnBuilder::default().with_files_limit(10).with_db_path(directory.path().to_owned()).build().unwrap();
    let (sender, _notifications) = async_channel::unbounded();
    let node = TestConsensus::with_db(open_db(), &v2(&config), sender);
    let node_workers = node.init();
    let other = TestConsensus::new(&v2(&config));
    let other_workers = other.init();
    let mut witness = Witness::new(&config);
    let mut other_witness = Witness::new(&config);

    // Shared chain, then branch A (node, 2 blocks) and a heavier branch B (other, 3).
    let shared = mine(&node, &mut witness, &[&other], 58).await;
    for block in &shared {
        other_witness.extend(block).await;
    }
    let branch_a = mine(&node, &mut witness, &[], 2).await;
    node.wait_for_pruning_to_settle(std::time::Duration::from_secs(120));

    let stored = |consensus: &TestConsensus, block: &Block| {
        let state = consensus.virtual_processor.simnet_issuance_state_for_test(block.hash());
        let record = consensus.virtual_processor.simnet_issuance_record_for_test(block.hash());
        (state, record)
    };
    let check_pruned = |consensus: &TestConsensus, blocks: &[Block], expected: &HashMap<Hash, IncrementalIssuanceState>| -> usize {
        let pruning_point = consensus.pruning_point();
        let position = blocks.iter().position(|block| block.hash() == pruning_point).expect("pruning point is a mined block");
        assert!(position > 20, "pruning point must be well above the early chain (at {position})");
        for block in &blocks[..position] {
            assert_eq!(stored(consensus, block), (None, None), "state and record below the pruning point are pruned");
        }
        let (anchor, _) = stored(consensus, &blocks[position]);
        assert_eq!(anchor, Some(expected[&pruning_point]), "the pruning point keeps its state as the anchor");
        for block in &blocks[position + 1..] {
            let (state, record) = stored(consensus, block);
            assert!(state.is_some() && record.is_some(), "history above the pruning point is kept");
        }
        position
    };
    let chain_a: Vec<Block> = shared.iter().chain(&branch_a).cloned().collect();
    let first_position = check_pruned(&node, &chain_a, &witness.states);

    // Reorganize onto B right above the pruning point.
    let branch_b = mine(&other, &mut other_witness, &[], 3).await;
    for block in &branch_b {
        assert!(submit(&node, block).await.has_block_body());
    }
    assert_eq!(node.get_sink(), branch_b[2].hash(), "node reorganized onto the heavier branch");
    // More blocks on B move the pruning point past the old one.
    let more = mine(&other, &mut other_witness, &[&node], 6).await;
    node.wait_for_pruning_to_settle(std::time::Duration::from_secs(120));
    let chain_b: Vec<Block> = shared.iter().chain(&branch_b).chain(&more).cloned().collect();
    let second_position = check_pruned(&node, &chain_b, &other_witness.states);
    assert!(second_position > first_position, "the pruning point moved after the reorganization");
    let sink = node.get_sink();
    assert_eq!(node.virtual_processor.simnet_issuance_state_for_test(sink), Some(other_witness.states[&sink]));

    // Restart: the startup audit must anchor at the pruning point, not panic.
    node.shutdown(node_workers);
    drop(node);
    let (sender, _notifications) = async_channel::unbounded();
    let reopened = TestConsensus::with_db(open_db(), &v2(&config).to_builder().skip_adding_genesis().build(), sender);
    let reopened_workers = reopened.init();
    let report = reopened.virtual_processor.audit_and_repair_simnet_issuance_states(1_000).unwrap();
    assert_eq!(report.unrecoverable, None);
    assert!(report.repaired.is_empty() && report.inconsistent_records.is_empty());
    assert_eq!(report.start_index, second_position as u64 + 1, "anchored at the pruning point (chain index = position + 1)");

    let tip = reopened.get_sink();
    let mut inflated = other_witness.states[&tip];
    inflated.minted += 1;
    inflated.deferred += 1;
    let forged = other_witness.forge(tip, 50_000, encode_state_field(&inflated).to_vec());
    assert_eq!(submit(&reopened, &forged).await, StatusDisqualifiedFromChain);
    mine(&other, &mut other_witness, &[&reopened], 3).await;
    let sink = reopened.get_sink();
    let state = other_witness.states[&sink];
    assert_eq!(reopened.virtual_processor.simnet_issuance_state_for_test(sink), Some(state));
    assert!(state.minted <= MAX_SOMPI && state.paid + state.deferred == state.minted, "conservation after restart");

    reopened.shutdown(reopened_workers);
    other.shutdown(other_workers);
    witness.shutdown();
    other_witness.shutdown();
}

/// Review findings V2R-1, V2R-2, V2R-5 and V2R-6. The sink has no child field. A
/// corrupt, undecodable or missing sink record is re-derived from the sink's own
/// validated block data and rewritten, the authentic state is kept, and the honest
/// child validates without a resync. When the stored state and record agree with
/// each other but not with the block data, the audit refuses (resync) instead of
/// guessing. The template builder refuses on a local fault instead of silently
/// omitting the field.
#[tokio::test]
async fn v2_refuses_unsettleable_sink_history_and_templates_on_local_faults() {
    use crate::model::stores::simnet_issuance_replay::{
        DbSimnetIssuanceReplayStore, DbSimnetIssuanceStateStore, SimnetIssuanceReplayRecord,
    };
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
    let write_record = |record: SimnetIssuanceReplayRecord| {
        let mut batch = rocksdb::WriteBatch::default();
        records.insert_batch(&mut batch, sink, record).unwrap();
        db.write(batch).unwrap();
    };
    let mut record_key = vec![kaspa_database::registry::DatabaseStorePrefixes::KascadeSimnetIssuanceReplay as u8];
    record_key.extend_from_slice(&sink.as_bytes());
    let damaged = |edit: &dyn Fn(&mut kaspa_consensus_core::issuance_checkpoint::IssuanceClaim)| {
        let mut claims: Vec<_> = original.claims(sink).collect();
        edit(&mut claims[0]);
        SimnetIssuanceReplayRecord::from_attributed(
            sink,
            original.selected_parent,
            original.selected_index,
            &claims,
            original.release(sink).as_ref(),
        )
        .unwrap()
    };
    let authentic = witness.states[&sink];

    // V2R-6: with a local fault the template is refused, not built without the field.
    write_record(damaged(&|claim| claim.minted += 7));
    let template = node.try_build_block_template_with_parents(vec![sink], miner(vec![]));
    assert!(matches!(template, Err(crate::errors::RuleError::BadSimnetIssuanceCommitment(..))), "{template:?}");

    type Corruption<'a> = Box<dyn Fn() + 'a>;
    let cases: Vec<(&str, Corruption)> = vec![
        // V2R-1: the record no longer reproduces the sink's deferred accrual.
        ("decodable flip that changes the deferred liability", Box::new(|| write_record(damaged(&|claim| claim.minted += 7)))),
        // A flip the dev-accrual ledger cannot see.
        (
            "decodable flip invisible to the dev-accrual ledger",
            Box::new(|| write_record(damaged(&|claim| claim.reward_source = Hash::from_u64_word(77)))),
        ),
        // V2R-2.
        ("undecodable record", Box::new(|| db.put(&record_key, [0xba, 0xd0]).unwrap())),
        ("missing record", Box::new(|| db.delete(&record_key).unwrap())),
    ];
    for (case, corrupt) in cases {
        corrupt();
        assert!(node.virtual_processor.simnet_issuance_v2_parent_check_for_test(sink).is_err(), "{case}: validation sees the fault");
        let report = node.virtual_processor.audit_and_repair_simnet_issuance_states(1_000).unwrap();
        assert_eq!(report.unrecoverable, None, "{case}: recovered, {report:?}");
        assert_eq!(report.rederived_records, vec![sink], "{case}: record re-derived, {report:?}");
        assert!(!report.sink_unverified, "{case}: the authentic stored state agrees with the re-derivation");
        assert_eq!(node.virtual_processor.simnet_issuance_state_for_test(sink), Some(authentic), "{case}: state untouched");
        assert_eq!(records.get(sink).unwrap(), Some(original.clone()), "{case}: the original record is reproduced exactly");
        assert_eq!(node.virtual_processor.simnet_issuance_v2_parent_check_for_test(sink), Ok(()), "{case}: no fail-stop loop");
    }

    // The stored state and the record agree with each other but not with the sink's
    // block data (both tampered consistently): no source can be trusted, so refuse.
    let states = DbSimnetIssuanceStateStore::new(db.clone());
    let tampered_record = damaged(&|claim| claim.minted += 7);
    let parent_state = witness.states[&original.selected_parent];
    let tampered_claims: Vec<_> = tampered_record.claims(sink).collect();
    let tampered_state = parent_state.apply(sink, &tampered_claims, tampered_record.release(sink).as_ref(), MAX_SOMPI).unwrap();
    write_record(tampered_record);
    let mut batch = rocksdb::WriteBatch::default();
    states.insert_batch(&mut batch, sink, tampered_state).unwrap();
    db.write(batch).unwrap();
    let report = node.virtual_processor.audit_and_repair_simnet_issuance_states(1_000).unwrap();
    assert_eq!(report.unrecoverable.as_ref().map(|(block, _)| *block), Some(sink), "consistent double tampering: refused, {report:?}");
    assert_eq!(node.virtual_processor.simnet_issuance_state_for_test(sink), Some(tampered_state), "refusal rewrites nothing");
    let mut batch = rocksdb::WriteBatch::default();
    states.insert_batch(&mut batch, sink, authentic).unwrap();
    db.write(batch).unwrap();

    // Restoring the record makes the node healthy again: nothing was cached against
    // the honest child.
    write_record(original.clone());
    let report = node.virtual_processor.audit_and_repair_simnet_issuance_states(1_000).unwrap();
    assert_eq!((report.unrecoverable, report.repaired.len()), (None, 0));
    let honest_child = witness.forge(sink, 61_000, witness.field(sink));
    assert_eq!(submit(&node, &honest_child).await, StatusUTXOValid);
    node.shutdown(node_workers);
    witness.shutdown();
}

/// V2R-5: the pruning-point exemption applies only when the predecessor state is
/// absent, never when it is unreadable.
#[tokio::test]
async fn v2_pruning_point_exemption_does_not_cover_unreadable_predecessor_states() {
    let config = base_config(|params| {
        params.blockrate.finality_depth = 3;
        params.blockrate.pruning_depth = 12;
    });
    let directory = kaspa_database::utils::get_kaspa_tempdir();
    let db = ConnBuilder::default().with_files_limit(10).with_db_path(directory.path().to_owned()).build().unwrap();
    let (sender, _notifications) = async_channel::unbounded();
    let node = TestConsensus::with_db(db.clone(), &v2(&config), sender);
    let node_workers = node.init();
    let mut witness = Witness::new(&config);
    let blocks = mine(&node, &mut witness, &[], 40).await;
    node.wait_for_pruning_to_settle(std::time::Duration::from_secs(120));
    let pruning_point = node.pruning_point();
    let position = blocks.iter().position(|block| block.hash() == pruning_point).unwrap();
    // Pruned predecessor: the anchor is accepted.
    assert_eq!(node.virtual_processor.simnet_issuance_v2_parent_check_for_test(pruning_point), Ok(()));
    // Unreadable predecessor: a local fault, not an exemption.
    let mut key = vec![kaspa_database::registry::DatabaseStorePrefixes::KascadeSimnetIssuanceStateV2 as u8];
    key.extend_from_slice(&blocks[position - 1].hash().as_bytes());
    db.put(key, [0xba, 0xd0]).unwrap();
    assert!(node.virtual_processor.simnet_issuance_v2_parent_check_for_test(pruning_point).is_err());
    node.shutdown(node_workers);
    witness.shutdown();
}

#[tokio::test]
async fn v2_audit_detects_and_repairs_tampered_states_and_refuses_unrecoverable_ones() {
    use crate::model::stores::simnet_issuance_replay::{
        DbSimnetIssuanceReplayStore, DbSimnetIssuanceStateStore, SimnetIssuanceReplayRecord,
    };
    let config = base_config(|_| {});
    let rule_config = v2(&config);
    let directory = kaspa_database::utils::get_kaspa_tempdir();
    let open_db = || ConnBuilder::default().with_files_limit(10).with_db_path(directory.path().to_owned()).build().unwrap();
    let db = open_db();
    let (sender, _notifications) = async_channel::unbounded();
    let node = TestConsensus::with_db(db.clone(), &rule_config, sender);
    let node_workers = node.init();
    let mut witness = Witness::new(&config);
    let chain: Vec<Hash> = mine(&node, &mut witness, &[], 8).await.iter().map(|block| block.hash()).collect();
    let states = DbSimnetIssuanceStateStore::new(db.clone());
    let records = DbSimnetIssuanceReplayStore::new(db.clone());
    let write_state = |block: Hash, state: IncrementalIssuanceState| {
        let mut batch = rocksdb::WriteBatch::default();
        states.insert_batch(&mut batch, block, state).unwrap();
        db.write(batch).unwrap();
    };
    let inflate =
        |state: IncrementalIssuanceState| IncrementalIssuanceState { minted: state.minted + 1, deferred: state.deferred + 1, ..state };
    let state_key = |block: Hash| {
        let mut key = vec![kaspa_database::registry::DatabaseStorePrefixes::KascadeSimnetIssuanceStateV2 as u8];
        key.extend_from_slice(&block.as_bytes());
        key
    };
    let audit = || node.virtual_processor.audit_and_repair_simnet_issuance_states(1_000).unwrap();
    let clean = audit();
    assert_eq!((clean.checked, clean.repaired.len(), clean.sink_unverified, clean.unrecoverable.clone()), (8, 0, false, None));

    // Decodable tampering mid-chain, undecodable bytes elsewhere: both repaired from
    // records, authenticated by the next block's on-chain field.
    write_state(chain[2], inflate(witness.states[&chain[2]]));
    db.put(state_key(chain[4]), [0xee; 3]).unwrap();
    let report = audit();
    assert_eq!(report.repaired, vec![chain[2], chain[4]]);
    assert!(report.unrecoverable.is_none());
    for block in &chain {
        assert_eq!(states.get(*block).unwrap(), Some(witness.states[block]));
    }

    // A tampered record with an authentic state is reported, not "repaired".
    let original_record = records.get(chain[5]).unwrap().unwrap();
    let bogus_record = SimnetIssuanceReplayRecord::from_attributed(
        chain[5],
        original_record.selected_parent,
        original_record.selected_index,
        &[],
        None,
    )
    .unwrap();
    let mut batch = rocksdb::WriteBatch::default();
    records.insert_batch(&mut batch, chain[5], bogus_record).unwrap();
    db.write(batch).unwrap();
    // The tampered record is re-derived from the block's own data and rewritten;
    // the authentic state is kept.
    let report = audit();
    assert_eq!((report.repaired.len(), report.inconsistent_records.clone()), (0, vec![]));
    assert_eq!(report.rederived_records, vec![chain[5]]);
    assert_eq!(records.get(chain[5]).unwrap(), Some(original_record));

    // Before any audit, validation detects the tampered sink state as a local fault
    // (not reproducible from its record and the grandparent state) and fail-stops
    // instead of caching a verdict against the honest child.
    let tip = chain[7];
    write_state(tip, inflate(witness.states[&tip]));
    let fault = node.virtual_processor.simnet_issuance_v2_parent_check_for_test(tip).unwrap_err();
    assert!(fault.contains("not reproducible"), "{fault}");
    // The audit repairs the sink from its record, which the re-derivation from the
    // sink's block data confirms, and the honest child is accepted: no cached
    // verdict was ever written against it.
    let report = audit();
    assert!(!report.sink_unverified);
    assert!(report.rederived_records.is_empty());
    assert_eq!(report.repaired, vec![tip]);
    assert_eq!(node.virtual_processor.simnet_issuance_v2_parent_check_for_test(tip), Ok(()));
    let honest_child = witness.forge(tip, 50_000, witness.field(tip));
    assert_eq!(submit(&node, &honest_child).await, StatusUTXOValid);
    witness.extend(&honest_child).await;

    // State and record both corrupted mid-chain: re-derived from the block's own data,
    // authenticated by the next block's on-chain field, and both rewritten.
    write_state(chain[3], inflate(witness.states[&chain[3]]));
    let mut batch = rocksdb::WriteBatch::default();
    let record3 = records.get(chain[3]).unwrap().unwrap();
    records
        .insert_batch(
            &mut batch,
            chain[3],
            SimnetIssuanceReplayRecord::from_attributed(chain[3], record3.selected_parent, record3.selected_index, &[], None).unwrap(),
        )
        .unwrap();
    db.write(batch).unwrap();
    let report = audit();
    assert_eq!(
        (report.unrecoverable.clone(), report.repaired.clone(), report.rederived_records.clone()),
        (None, vec![chain[3]], vec![chain[3]])
    );
    assert_eq!(states.get(chain[3]).unwrap(), Some(witness.states[&chain[3]]));
    assert_eq!(records.get(chain[3]).unwrap(), Some(record3));

    // Sink state and record tampered consistently with each other: they contradict
    // the sink's block data and no child field exists, so nothing can be trusted.
    // Unrecoverable, and a restart refuses to run.
    let sink = honest_child.hash();
    let sink_record = records.get(sink).unwrap().unwrap();
    let mut claims: Vec<_> = sink_record.claims(sink).collect();
    claims[0].minted += 7;
    let forged_record = SimnetIssuanceReplayRecord::from_attributed(
        sink,
        sink_record.selected_parent,
        sink_record.selected_index,
        &claims,
        sink_record.release(sink).as_ref(),
    )
    .unwrap();
    let forged_state = witness.states[&tip].apply(sink, &claims, forged_record.release(sink).as_ref(), MAX_SOMPI).unwrap();
    let mut batch = rocksdb::WriteBatch::default();
    records.insert_batch(&mut batch, sink, forged_record).unwrap();
    db.write(batch).unwrap();
    write_state(sink, forged_state);
    assert_eq!(audit().unrecoverable.map(|(block, _)| block), Some(sink));
    node.shutdown(node_workers);
    drop(node);
    drop(states);
    drop(records);
    drop(db);
    let reopen = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        let (sender, _notifications) = async_channel::unbounded();
        TestConsensus::with_db(open_db(), &rule_config.to_builder().skip_adding_genesis().build(), sender)
    }));
    let message = reopen.err().map(|payload| payload.downcast_ref::<String>().cloned().unwrap_or_default()).unwrap_or_default();
    assert!(message.contains("H-2 V2 issuance state cannot be recovered"), "refused to start for the wrong reason: {message:?}");
    witness.shutdown();
}

/// V2R-1 recovery path: re-deriving each chain block's record from its own
/// validated data (no fees, no stored record) reproduces exactly what validation
/// wrote, and the same state.
fn assert_rederivation_reproduces(node: &TestConsensus, blocks: &[Hash]) {
    for block in blocks {
        let (record, state) =
            node.virtual_processor.simnet_issuance_v2_rederive_for_test(*block).unwrap_or_else(|| panic!("re-derivation of {block}"));
        assert_eq!(Some(record), node.virtual_processor.simnet_issuance_record_for_test(*block), "record of {block}");
        assert_eq!(Some(state), node.virtual_processor.simnet_issuance_state_for_test(*block), "state of {block}");
    }
}

/// Real developer-fee accrual and payout settlements: the V2 state's deferred
/// liability tracks consensus dev accrual exactly, payouts are releases, and
/// a forged commitment that hides a payout is rejected.
#[tokio::test]
async fn v2_tracks_real_developer_fee_accrual_and_payouts() {
    let config = base_config(|params| {
        params.dev_fee_accrual_activation = kaspa_consensus_core::config::params::ForkActivation::always();
        params.dev_fee_payout_interval = 4;
        params.dev_fee_permille = 50;
        params.dev_fee_recipient = Some([7u8; 43]);
    });
    let node = TestConsensus::new(&v2(&config));
    let node_workers = node.init();
    let mut witness = Witness::new(&config);
    let blocks = mine(&node, &mut witness, &[], 14).await;
    let states: Vec<_> = blocks.iter().map(|block| witness.states[&block.hash()]).collect();
    let accruals = states.windows(2).filter(|pair| pair[1].deferred > pair[0].deferred).count();
    let payouts: Vec<_> = states.windows(2).filter(|pair| pair[1].deferred < pair[0].deferred).map(|pair| pair[1]).collect();
    assert!(accruals >= 5, "dev fee must accrue on ordinary blocks");
    assert!(!payouts.is_empty(), "at least one payout interval must be crossed");
    for state in &states {
        assert_eq!(state.deferred, node.virtual_processor.dev_accrued_at_for_test(state.tip), "deferred == consensus accrual");
        assert_eq!(state.paid + state.deferred, state.minted);
        assert!(state.minted <= MAX_SOMPI);
    }
    assert_rederivation_reproduces(&node, &blocks.iter().map(|block| block.hash()).collect::<Vec<_>>());
    // Hiding the most recent payout (claiming the balance is still deferred) is rejected.
    let tip = node.get_sink();
    let last = witness.states[&tip];
    let mut hidden = last;
    hidden.deferred += 1;
    hidden.paid -= 1;
    assert_eq!(submit(&node, &witness.forge(tip, 60_000, encode_state_field(&hidden).to_vec())).await, StatusDisqualifiedFromChain);
    node.shutdown(node_workers);
    witness.shutdown();
}

/// Merged parallel blocks, including red and non-DAA ones, are attributed from the
/// node's own validated mergeset. Ineligible (non-DAA) sources mint nothing.
#[tokio::test]
async fn v2_handles_red_and_non_daa_merges() {
    let config = base_config(|params| {
        params.blockrate.ghostdag_k = 1;
        params.blockrate.difficulty_sample_rate = 1;
        params.difficulty_window_size = 4;
        params.min_difficulty_window_size = 2;
    });
    let node = TestConsensus::new(&v2(&config));
    let node_workers = node.init();
    let mut witness = Witness::new(&config);
    mine(&node, &mut witness, &[], 3).await;
    let fork = node.get_sink();

    // Side chain from the fork point, built by the rule-off witness (side blocks are
    // never chain blocks, so they carry no field), while the main chain advances.
    let side_builder = TestConsensus::new(&config);
    let side_workers = side_builder.init();
    let mut shared_chain = Vec::new();
    let mut cursor = fork;
    while cursor != config.genesis.hash {
        shared_chain.push(node.get_block(cursor).unwrap());
        cursor = shared_chain.last().unwrap().header.direct_parents()[0];
    }
    for block in shared_chain.iter().rev() {
        assert_eq!(submit(&side_builder, block).await, StatusUTXOValid);
    }
    let mut side = Vec::new();
    let mut parent = fork;
    for i in 0..3u64 {
        let block = build(&side_builder, vec![parent], witness.states[&fork].selected_index + 1 + i, 70_000 + i, vec![0x53]);
        assert_eq!(submit(&side_builder, &block).await, StatusUTXOValid);
        parent = block.hash();
        side.push(block);
    }
    side_builder.shutdown(side_workers);
    mine(&node, &mut witness, &[], 8).await;
    for block in &side {
        assert!(submit(&witness.consensus, block).await.has_block_body());
        assert!(submit(&node, block).await.has_block_body());
    }
    let main_tip = node.get_sink();
    let index = witness.states[&main_tip].selected_index + 1;
    let pending = witness.consensus.lkg_virtual_state.load_full();
    assert_eq!(pending.ghostdag_data.selected_parent, main_tip);
    let reds = pending.ghostdag_data.mergeset_reds.len();
    let non_daa = pending.mergeset_non_daa.len();
    let merger = build(&node, vec![main_tip, side[2].hash()], index, index, b"merger".to_vec());
    assert_eq!(submit(&node, &merger).await, StatusUTXOValid);
    let before = witness.states[&main_tip];
    let after = witness.extend(&merger).await;
    assert!(reds > 0, "expected red merged blocks (k = 1)");
    assert!(non_daa > 0, "expected non-DAA merged blocks (window 4)");
    let eligible = pending.ghostdag_data.mergeset_blues.len() + reds - non_daa;
    assert_eq!(after.claim_count - before.claim_count, eligible as u64, "one claim per eligible source");
    assert_rederivation_reproduces(&node, &[merger.hash()]);

    // A commitment that counts the non-DAA blocks as minted is rejected.
    let mut overcounted = after;
    overcounted.minted += 1;
    overcounted.paid += 1;
    assert_eq!(
        submit(&node, &witness.forge(merger.hash(), 80_000, encode_state_field(&overcounted).to_vec())).await,
        StatusDisqualifiedFromChain
    );
    let next = mine(&node, &mut witness, &[], 1).await;
    assert_eq!(node.get_sink(), next[0].hash());
    node.shutdown(node_workers);
    witness.shutdown();
}

/// Receiver-side authentication of a peer-supplied pruning-point state against
/// real chain data, with forged states and adversarial child bodies. The node's
/// headers and bodies are real; the state offer stands in for a peer message.
#[tokio::test]
async fn v2_pruning_point_state_import_rejects_forged_states_and_adversarial_child_data() {
    use crate::pipeline::virtual_processor::ImportedStateError as E;
    let config = base_config(|params| {
        params.blockrate.finality_depth = 3;
        params.blockrate.pruning_depth = 12;
    });
    let node = TestConsensus::new(&v2(&config));
    let node_workers = node.init();
    let mut witness = Witness::new(&config);
    let blocks = mine(&node, &mut witness, &[], 40).await;
    // The import checks the state against the current pruning point, so it must not
    // move under the test: wait until pruning has caught up with the sink.
    node.wait_for_pruning_to_settle(std::time::Duration::from_secs(120));
    let pp = node.pruning_point();
    let position = blocks.iter().position(|block| block.hash() == pp).expect("pruning point is one of the mined blocks");
    let child = blocks[position + 1].clone();
    let honest = witness.states[&pp];
    let import = |state, block: &Block| node.virtual_processor.import_simnet_issuance_v2_state(state, block);

    // Forged states.
    let inflated = IncrementalIssuanceState { minted: honest.minted + 1, deferred: honest.deferred + 1, ..honest };
    assert_eq!(import(inflated, &child), Err(E::CommitmentMismatch));
    assert!(matches!(import(witness.states[&blocks[position - 1].hash()], &child), Err(E::WrongContext(_))));
    assert!(matches!(
        import(IncrementalIssuanceState { network_id: Hash::from_u64_word(9), ..honest }, &child),
        Err(E::WrongContext(_))
    ));
    // Adversarial child data.
    assert!(matches!(import(honest, &blocks[position + 2]), Err(E::UnauthenticatedChild(_))), "not the selected child");
    let swapped = Block::from_arcs(child.header.clone(), blocks[position + 2].transactions.clone());
    assert!(matches!(import(honest, &swapped), Err(E::UnauthenticatedChild(_))), "body does not match header");
    assert!(matches!(import(honest, &Block::from_header_arc(child.header.clone())), Err(E::UnauthenticatedChild(_))));
    let unknown = witness.forge(pp, 90_000, encode_state_field(&inflated).to_vec());
    assert!(matches!(import(inflated, &unknown), Err(E::UnauthenticatedChild(_))), "child unknown to this node's headers");
    // A known side child carrying a forged field is not on the headers-selected chain.
    assert!(submit(&node, &unknown).await.has_block_body());
    assert!(matches!(import(inflated, &unknown), Err(E::UnauthenticatedChild(_))));

    // The honest offer installs.
    assert_eq!(import(honest, &child), Ok(()));
    assert_eq!(node.virtual_processor.simnet_issuance_state_for_test(pp), Some(honest));

    // Self-consistent but grossly inflated states are refused by the schedule
    // bound before the commitment is even compared.
    let gross = IncrementalIssuanceState { minted: MAX_SOMPI / 2, deferred: MAX_SOMPI / 2 - honest.paid, ..honest };
    assert!(matches!(import(gross, &child), Err(E::AboveScheduleBound { .. })));
    let unbalanced = IncrementalIssuanceState { deferred: honest.deferred + 1, ..honest };
    assert!(matches!(import(unbalanced, &child), Err(E::Conservation(_))));
    // The wire form used over P2P: strict decoding, then the same checks.
    let encoded = node.virtual_processor.simnet_issuance_v2_state_encoded(pp).expect("the node holds its pruning point's state");
    let decoded: IncrementalIssuanceState = bincode::deserialize(&encoded).unwrap();
    assert_eq!(decoded, honest);
    let import_encoded = |bytes: &[u8], block: &Block| node.virtual_processor.import_simnet_issuance_v2_state_encoded(bytes, block);
    let mut trailing = encoded.clone();
    trailing.push(0);
    assert!(import_encoded(&trailing, &child).unwrap_err().contains("trailing"));
    assert!(import_encoded(&encoded[..encoded.len() - 1], &child).unwrap_err().contains("undecodable"));
    assert!(import_encoded(&[], &child).is_err());
    // The daemon test's dishonest syncer flips bit 0 of byte 72: that must land in
    // the history root (decodable, conserving), so only the commitment catches it.
    let mut flipped = encoded.clone();
    flipped[72] ^= 1;
    let flipped_state: IncrementalIssuanceState = bincode::deserialize(&flipped).unwrap();
    assert_eq!(IncrementalIssuanceState { history_root: honest.history_root, ..flipped_state }, honest);
    assert_ne!(flipped_state.history_root, honest.history_root);
    assert!(import_encoded(&flipped, &child).unwrap_err().contains("CommitmentMismatch"));
    import_encoded(&encoded, &child).unwrap();
    // Not demonstrated here: a heavier attacker chain forked at the pruning point is
    // refused by an already-synced node (PruningViolation), so the honest-majority
    // limit can only be exercised with a genuinely fresh receiver during IBD.
    node.shutdown(node_workers);
    witness.shutdown();
}

// Independent review of V2 (separate author). See
// docs/development/PHASE6_H2_V2_INDEPENDENT_REVIEW_2026-12-10.md.
#[path = "simnet_issuance_v2_independent_review_tests.rs"]
mod independent_review;

/// Bytes and entries stored under one RocksDB prefix.
fn prefix_usage(db: &kaspa_database::prelude::DB, prefix: u8) -> (usize, usize) {
    db.prefix_iterator([prefix])
        .map(Result::unwrap)
        .take_while(|(key, _)| key.first() == Some(&prefix))
        .fold((0, 0), |(entries, bytes), (key, value)| (entries + 1, bytes + key.len() + value.len()))
}

/// Long-chain cost benchmark (manual: `cargo test --release -p kaspa-consensus --lib
/// v2_long_chain_cost_benchmark -- --ignored --nocapture`). Mines the same chain
/// shape on a V2 node and a rule-off node, with two parallel blocks per level so
/// every chain block merges a non-trivial mergeset, and reports:
/// - wall time per block for each, and the V2 overhead;
/// - the V2 state/record footprint with pruning, which must stay bounded by the
///   pruning window, not grow with chain length.
/// Asserts only the bounded footprint and exact conservation; timings are printed.
#[tokio::test]
#[ignore = "benchmark; run manually with --release"]
async fn v2_long_chain_cost_benchmark() {
    let levels: usize = std::env::var("H2_BENCH_LEVELS").ok().and_then(|v| v.parse().ok()).unwrap_or(1_500);
    let width: usize = std::env::var("H2_BENCH_WIDTH").ok().and_then(|v| v.parse().ok()).unwrap_or(2);
    let config = base_config(|params| {
        params.blockrate.finality_depth = 20;
        params.blockrate.pruning_depth = 60;
    });
    let records = kaspa_database::registry::DatabaseStorePrefixes::KascadeSimnetIssuanceReplay as u8;
    let states = kaspa_database::registry::DatabaseStorePrefixes::KascadeSimnetIssuanceStateV2 as u8;
    let mut report = Vec::new();
    for (label, rule_config) in [("rule off", config.clone()), ("V2", v2(&config))] {
        let directory = kaspa_database::utils::get_kaspa_tempdir();
        let db = ConnBuilder::default().with_files_limit(10).with_db_path(directory.path().to_owned()).build().unwrap();
        let (sender, _notifications) = async_channel::unbounded();
        let node = TestConsensus::with_db(db.clone(), &rule_config, sender);
        let workers = node.init();
        let start = std::time::Instant::now();
        let mut peak = (0, 0);
        let mut tips = vec![config.genesis.hash];
        for level in 0..levels {
            let index = level as u64 + 1;
            // `width` siblings over all previous tips: each chain block merges the
            // other `width - 1` siblings of the level below (wide-mergeset worst case
            // when `width` approaches the GHOSTDAG k / mergeset limit).
            let mut next = Vec::with_capacity(width);
            for sibling in 0..width {
                let block = build(&node, tips.clone(), index, sibling as u64 * 1_000_000 + index, b"w".to_vec());
                assert!(submit(&node, &block).await.has_block_body());
                next.push(block.hash());
            }
            tips = next;
            if level % 250 == 249 {
                node.wait_for_pruning_to_settle(std::time::Duration::from_secs(300));
                let (r, s) = (prefix_usage(&db, records), prefix_usage(&db, states));
                peak = (peak.0.max(r.0 + s.0), peak.1.max(r.1 + s.1));
            }
        }
        let elapsed = start.elapsed();
        let blocks = width * levels;
        if label == "V2" {
            let sink = node.get_sink();
            let state = node.virtual_processor.simnet_issuance_state_for_test(sink).unwrap();
            assert_eq!(state.paid + state.deferred, state.minted);
            assert_eq!(state.selected_index as usize, levels, "every level added one chain block");
            println!(
                "H2-BENCH V2: sink state selected_index {} claim_count {} minted {}",
                state.selected_index, state.claim_count, state.minted
            );
            // Bounded by the pruning window (pruning depth + finality slack), with
            // both parallel blocks of each level possibly holding a state.
            let bound = 2 * width * (60 + 2 * 20 + 250);
            assert!(peak.0 <= bound, "V2 footprint grew with chain length: {} entries > {bound}", peak.0);
            println!(
                "H2-BENCH V2 (width {width}): peak {} entries / {} bytes for records+states over {blocks} blocks (unpruned would be ~{} entries)",
                peak.0,
                peak.1,
                2 * blocks
            );
        }
        println!("H2-BENCH {label}: {blocks} blocks in {:.2?} = {:.3} ms/block", elapsed, elapsed.as_secs_f64() * 1e3 / blocks as f64);
        report.push(elapsed);
        node.shutdown(workers);
    }
    println!("H2-BENCH V2 overhead: {:+.1}%", (report[1].as_secs_f64() / report[0].as_secs_f64() - 1.0) * 100.0);
}

/// Worst-case mergeset benchmark (manual: `cargo test --release -p kaspa-consensus
/// --lib v2_max_mergeset_cost_benchmark -- --ignored --nocapture`). Each round grows
/// `H2_BENCH_STRANDS` (default 16 = max block parents on Simnet) independent strands
/// of `H2_BENCH_DEPTH` (default 16) blocks from the last merger, then one merger
/// block references every strand tip, so its mergeset is
/// `(strands - 1) * depth + 1` blocks (241 by default, against the Simnet mergeset
/// limit of 248) with many reds (anticones exceed k = 124). V2 settles every one of
/// those sources in the merger's coinbase. Reports the validation time of merger
/// blocks alone and of all blocks, rule off vs V2; asserts conservation, the merger
/// mergeset size, and that each merger's record re-derives exactly from block data.
#[tokio::test]
#[ignore = "benchmark; run manually with --release"]
async fn v2_max_mergeset_cost_benchmark() {
    let env = |name: &str, default: usize| std::env::var(name).ok().and_then(|v| v.parse().ok()).unwrap_or(default);
    let (strands, depth, rounds) = (env("H2_BENCH_STRANDS", 16), env("H2_BENCH_DEPTH", 16), env("H2_BENCH_ROUNDS", 40));
    let config = base_config(|_| {});
    let limit = config.params.mergeset_size_limit() as usize;
    let mut merger_times = Vec::new();
    for (label, rule_config) in [("rule off", config.clone()), ("V2", v2(&config))] {
        let node = TestConsensus::new(&rule_config);
        let workers = node.init();
        let (mut all, mut mergers) = (std::time::Duration::ZERO, std::time::Duration::ZERO);
        let (mut blocks, mut max_mergeset, mut max_reds) = (0usize, 0usize, 0usize);
        let mut base = config.genesis.hash;
        let mut index = 0u64;
        for round in 0..rounds {
            let mut tips = vec![base; strands];
            for _ in 0..depth {
                index += 1;
                for (strand, tip) in tips.iter_mut().enumerate() {
                    let block = build(&node, vec![*tip], index, (round * strands + strand) as u64 * 1_000_000 + index, b"s".to_vec());
                    let start = std::time::Instant::now();
                    assert!(submit(&node, &block).await.has_block_body());
                    all += start.elapsed();
                    blocks += 1;
                    *tip = block.hash();
                }
            }
            index += 1;
            let merger = build(&node, tips.clone(), index, index, b"m".to_vec());
            let start = std::time::Instant::now();
            let status = submit(&node, &merger).await;
            let elapsed = start.elapsed();
            assert_eq!(status, StatusUTXOValid, "{label}: merger of round {round}");
            all += elapsed;
            mergers += elapsed;
            blocks += 1;
            assert_eq!(node.get_sink(), merger.hash());
            let ghostdag =
                crate::model::stores::ghostdag::GhostdagStoreReader::get_data(node.ghostdag_store().as_ref(), merger.hash()).unwrap();
            let mergeset = ghostdag.mergeset_blues.len() + ghostdag.mergeset_reds.len();
            assert!(mergeset <= limit);
            max_mergeset = max_mergeset.max(mergeset);
            max_reds = max_reds.max(ghostdag.mergeset_reds.len());
            if label == "V2" {
                let state = node.virtual_processor.simnet_issuance_state_for_test(merger.hash()).unwrap();
                assert_eq!(state.paid + state.deferred, state.minted);
                assert_rederivation_reproduces(&node, &[merger.hash()]);
            }
            base = merger.hash();
        }
        assert_eq!(max_mergeset, (strands - 1) * depth + 1, "merger mergeset shape");
        println!(
            "H2-MAXMS {label}: {rounds} mergers (mergeset {max_mergeset}/{limit}, up to {max_reds} reds): {:.3} ms/merger; all {blocks} blocks {:.3} ms/block",
            mergers.as_secs_f64() * 1e3 / rounds as f64,
            all.as_secs_f64() * 1e3 / blocks as f64
        );
        merger_times.push(mergers);
        node.shutdown(workers);
    }
    println!("H2-MAXMS V2 merger overhead: {:+.1}%", (merger_times[1].as_secs_f64() / merger_times[0].as_secs_f64() - 1.0) * 100.0);
}

/// V2R-1 recovery with real transaction fees: re-derivation needs no mergeset
/// fees, yet reproduces the record of a block whose coinbase recycles a signed
/// spend's fee; a corrupt record of that block is repaired from block data and the
/// next block validates.
#[tokio::test]
async fn v2_rederivation_reproduces_settlements_that_recycle_real_fees() {
    use kaspa_consensus_core::{
        api::args::TransactionValidationArgs,
        constants::TX_VERSION_TOCCATA,
        sign::sign,
        subnets::SUBNETWORK_ID_NATIVE,
        tx::{MutableTransaction, Transaction, TransactionInput, TransactionOutpoint, TransactionOutput},
    };
    const FEE: u64 = 100_000;
    let config = base_config(|_| {});
    let node = TestConsensus::new(&v2(&config));
    let node_workers = node.init();
    let mut witness = Witness::new(&config);
    let funding = mine(&node, &mut witness, &[], 5).await[1].clone();

    let key = secp256k1::Keypair::from_seckey_slice(secp256k1::SECP256K1, &[9; 32]).unwrap();
    let outpoint = TransactionOutpoint::new(funding.transactions[0].id(), 0);
    let (_, entry) = node.get_virtual_utxos(None, 64, false).into_iter().find(|(key, _)| *key == outpoint).unwrap();
    let unsigned = Transaction::new(
        TX_VERSION_TOCCATA,
        vec![TransactionInput::new_with_compute_budget(outpoint, vec![], 0, 0)],
        vec![TransactionOutput::new(entry.amount - FEE, entry.script_public_key.clone())],
        0,
        SUBNETWORK_ID_NATIVE,
        0,
        vec![],
    );
    let mut spend = MutableTransaction::from_tx(sign(MutableTransaction::with_entries(unsigned, vec![entry]), key).tx);
    node.validate_mempool_transaction(&mut spend, &TransactionValidationArgs::default()).unwrap();
    assert_eq!(spend.calculated_fee, Some(FEE));

    // The spend's block, then the chain block that merges it and recycles its fee.
    let parent = node.get_sink();
    let index = witness.states[&parent].selected_index + 1;
    let mut source = node.build_utxo_valid_block_with_parents(
        blockhash::NONE,
        vec![parent],
        miner(b"v2-miner".to_vec()),
        vec![std::sync::Arc::unwrap_or_clone(spend.tx)],
    );
    source.header.timestamp = node.params().genesis.timestamp + index * node.params().target_time_per_block();
    source.header.nonce = index;
    source.header.finalize();
    let source = source.to_immutable();
    assert_eq!(submit(&node, &source).await, StatusUTXOValid);
    witness.extend(&source).await;
    let recycler = mine(&node, &mut witness, &[], 1).await[0].clone();
    let paid: u64 = recycler.transactions[0].outputs.iter().map(|output| output.value).sum();
    let minted = witness.states[&recycler.hash()].minted - witness.states[&source.hash()].minted;
    assert_eq!(paid, minted + FEE, "the recycler's coinbase pays the source's subsidy plus the recycled fee");

    assert_rederivation_reproduces(&node, &[source.hash(), recycler.hash()]);

    // Corrupt the recycler's (sink) record: the audit re-derives it, and the honest
    // child validates without a resync.
    let original = node.virtual_processor.simnet_issuance_record_for_test(recycler.hash()).unwrap();
    let mut claims: Vec<_> = original.claims(recycler.hash()).collect();
    claims[0].paid -= 1;
    let damaged = crate::model::stores::simnet_issuance_replay::SimnetIssuanceReplayRecord::from_attributed(
        recycler.hash(),
        original.selected_parent,
        original.selected_index,
        &claims,
        original.release(recycler.hash()).as_ref(),
    )
    .unwrap();
    node.virtual_processor.simnet_issuance_record_overwrite_for_test(recycler.hash(), damaged);
    assert!(node.virtual_processor.simnet_issuance_v2_parent_check_for_test(recycler.hash()).is_err());
    let report = node.virtual_processor.audit_and_repair_simnet_issuance_states(1_000).unwrap();
    assert_eq!((report.unrecoverable.clone(), report.rederived_records.clone()), (None, vec![recycler.hash()]), "{report:?}");
    assert_eq!(node.virtual_processor.simnet_issuance_record_for_test(recycler.hash()), Some(original));
    mine(&node, &mut witness, &[], 1).await;
    node.shutdown(node_workers);
    witness.shutdown();
}

/// Reviewer residual after V2R-8: on a restart with the sink at the imported
/// pruning point, a stored pruning-point state that is well-formed but differs from
/// the commitment carried by a stored child body is not trusted: the pruning-point
/// import is marked incomplete so the next IBD fetches and authenticates it again.
/// The authentic state, with the same child bodies present, is accepted as is.
#[tokio::test]
async fn v2_restart_at_imported_pruning_point_checks_the_state_against_stored_child_bodies() {
    use crate::model::stores::{
        pruning::DbPruningStore,
        selected_chain::{DbSelectedChainStore, SelectedChainStore},
        simnet_issuance_replay::DbSimnetIssuanceStateStore,
    };
    use kaspa_database::prelude::CachePolicy;
    let config = base_config(|_| {});
    for tamper in [false, true] {
        let directory = kaspa_database::utils::get_kaspa_tempdir();
        let open_db = || ConnBuilder::default().with_files_limit(10).with_db_path(directory.path().to_owned()).build().unwrap();
        let (sender, _notifications) = async_channel::unbounded();
        let node = TestConsensus::with_db(open_db(), &v2(&config), sender);
        let node_workers = node.init();
        let mut witness = Witness::new(&config);
        let blocks = mine(&node, &mut witness, &[], 10).await;
        let pp = blocks[5].hash();
        let authentic = witness.states[&pp];
        node.shutdown(node_workers);
        drop(node);
        {
            let db = open_db();
            let mut batch = rocksdb::WriteBatch::default();
            DbSelectedChainStore::new(db.clone(), CachePolicy::Empty).init_with_pruning_point(&mut batch, pp).unwrap();
            DbPruningStore::new(db.clone()).set_batch(&mut batch, pp, 1).unwrap();
            if tamper {
                // Same tip and network, conserving, but not the committed state.
                let forged = IncrementalIssuanceState { minted: authentic.minted + 1, paid: authentic.paid + 1, ..authentic };
                DbSimnetIssuanceStateStore::new(db.clone()).insert_batch(&mut batch, pp, forged).unwrap();
            }
            db.write(batch).unwrap();
        }
        let (sender, _notifications) = async_channel::unbounded();
        let reopened = TestConsensus::with_db(open_db(), &v2(&config).to_builder().skip_adding_genesis().build(), sender);
        let report = reopened.virtual_processor.audit_and_repair_simnet_issuance_states(1_000).unwrap();
        assert!(report.unrecoverable.is_none(), "tamper={tamper}: {report:?}");
        assert_eq!(report.pruning_point_import_incomplete, tamper, "tamper={tamper}: {report:?}");
        assert_eq!(reopened.is_pruning_utxoset_stable(), !tamper, "tamper={tamper}: re-import only for the forged state");
        witness.shutdown();
    }
}
