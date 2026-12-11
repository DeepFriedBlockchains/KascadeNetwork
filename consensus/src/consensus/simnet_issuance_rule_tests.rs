//! Owner decision H-2: Simnet exercises for the isolated issuance commitment rule.
//!
//! Producers run without the rule and only build blocks. Receivers run with the
//! rule and see nothing but the blocks themselves. Every expected checkpoint is
//! derived by the producer's own attribution, independently of the receiver's
//! replay records.

use super::test_consensus::TestConsensus;
#[allow(unused_imports)]
use crate::model::stores::ghostdag::GhostdagStoreReader;
use crate::processes::coinbase::CoinbaseClaimBatch;
use kaspa_addresses::{Address, Prefix, Version};
use kaspa_consensus_core::{
    api::ConsensusApi,
    block::Block,
    blockhash,
    blockstatus::BlockStatus::{StatusDisqualifiedFromChain, StatusUTXOValid},
    coinbase::{CoinbaseTransactionTemplate, MinerData},
    config::{
        Config, ConfigBuilder,
        params::{DEVNET_PARAMS, SIMNET_PARAMS},
    },
    constants::MAX_SOMPI,
    issuance_checkpoint::{IssuanceCheckpoint, IssuanceClaim, IssuanceCommitmentField},
};
use kaspa_database::prelude::ConnBuilder;
use kaspa_hashes::Hash;
use kaspa_txscript::pay_to_address_script;

fn simnet_config() -> Config {
    ConfigBuilder::new(SIMNET_PARAMS.clone())
        .edit_consensus_params(|params| {
            params.blockrate.coinbase_maturity = 2;
            params.skip_proof_of_work = true;
        })
        .build()
}

fn miner(extra_data: Vec<u8>) -> MinerData {
    let key = secp256k1::Keypair::from_seckey_slice(secp256k1::SECP256K1, &[9; 32]).unwrap();
    let address = Address::new(Prefix::Simnet, Version::PubKey, &key.x_only_public_key().0.serialize());
    MinerData::new(pay_to_address_script(&address), extra_data)
}

fn field_for(checkpoint: &IssuanceCheckpoint) -> Vec<u8> {
    IssuanceCommitmentField::from_checkpoint(checkpoint).encode().to_vec()
}

/// Build a child of `parent` on `producer` without inserting it. `nonce` keeps
/// siblings distinct.
fn build_child(producer: &TestConsensus, parent: Hash, index: u64, nonce: u64, miner: MinerData) -> Block {
    let mut block = producer.build_utxo_valid_block_with_parents(blockhash::NONE, vec![parent], miner, vec![]);
    block.header.timestamp = producer.params().genesis.timestamp + index * producer.params().target_time_per_block();
    block.header.nonce = nonce;
    block.header.finalize();
    block.to_immutable()
}

/// Insert a block that extends the producer's selected tip and attribute its
/// settlement from the producer's pre-insertion virtual state.
async fn insert_and_attribute(producer: &TestConsensus, path: &mut Vec<Hash>, block: &Block) -> CoinbaseClaimBatch {
    let pending = producer.lkg_virtual_state.load_full();
    assert_eq!(pending.ghostdag_data.selected_parent, *path.last().unwrap());
    let index = path.len() as u64;
    assert_eq!(producer.validate_and_insert_block(block.clone()).virtual_state_task.await.unwrap(), StatusUTXOValid);
    assert_eq!(producer.get_sink(), block.hash());
    let coinbase = CoinbaseTransactionTemplate { tx: block.transactions[0].clone(), has_red_reward: false, dev_accrued: 0 };
    let context = crate::processes::coinbase::CoinbaseClaimContext {
        settlement_block: block.hash(),
        selected_index: index,
        daa_score: block.header.daa_score,
        deferred_before: 0,
    };
    let attributed = producer
        .services
        .coinbase_manager
        .attribute_settlement_claims(&coinbase, &pending.ghostdag_data, &pending.mergeset_rewards, &pending.mergeset_non_daa, context)
        .unwrap();
    assert!(attributed.deferred_payout.is_none());
    path.push(block.hash());
    attributed
}

/// Build, insert and attribute a selected child of the producer's tip.
async fn extend(producer: &TestConsensus, path: &mut Vec<Hash>, claims: &mut Vec<IssuanceClaim>, extra_data: Vec<u8>) -> Block {
    let index = path.len() as u64;
    let block = build_child(producer, *path.last().unwrap(), index, index, miner(extra_data));
    claims.extend(insert_and_attribute(producer, path, &block).await.claims);
    block
}

fn checkpoint_at(genesis: Hash, path: &[Hash], claims: &[IssuanceClaim]) -> IssuanceCheckpoint {
    IssuanceCheckpoint::derive_from_claims(genesis, *path.last().unwrap(), MAX_SOMPI, path, claims).unwrap()
}

async fn submit(consensus: &TestConsensus, block: &Block) -> kaspa_consensus_core::blockstatus::BlockStatus {
    consensus.validate_and_insert_block(block.clone()).virtual_state_task.await.unwrap();
    consensus.get_block_status(block.hash()).unwrap()
}

#[tokio::test]
async fn simnet_rule_accepts_replayed_commitment_and_disqualifies_forgeries_across_restart() {
    let config = simnet_config();
    let rule_config = config.to_builder().enable_simnet_issuance_commitment_rule().build();
    let genesis = config.genesis.hash;

    let producer = TestConsensus::new(&config);
    let producer_workers = producer.init();
    let directory = kaspa_database::utils::get_kaspa_tempdir();
    let open_db = || ConnBuilder::default().with_files_limit(10).with_db_path(directory.path().to_owned()).build().unwrap();
    let (sender, _notifications) = async_channel::unbounded();
    let receiver = TestConsensus::with_db(open_db(), &rule_config, sender);
    let receiver_workers = receiver.init();
    assert!(receiver.virtual_processor.simnet_issuance_rule_active());

    // Fieldless blocks are unaffected by the rule.
    let mut path = vec![genesis];
    let mut claims = Vec::new();
    for _ in 0..4 {
        let block = extend(&producer, &mut path, &mut claims, vec![]).await;
        assert_eq!(submit(&receiver, &block).await, StatusUTXOValid);
    }
    let tip = *path.last().unwrap();
    let honest = checkpoint_at(genesis, &path, &claims);
    assert!(honest.minted > 0 && honest.claim_count > 0);

    // Balanced inflation: a consensus-valid block without the rule, rejected with it.
    let mut inflated = honest;
    inflated.minted += 1;
    inflated.deferred += 1;
    let index = path.len() as u64;
    let forged = build_child(&producer, tip, index, 1_000 + index, miner(field_for(&inflated)));
    let control = TestConsensus::new(&config);
    let control_workers = control.init();
    for block in path[1..].iter().map(|hash| producer.get_block(*hash).unwrap()) {
        assert_eq!(submit(&control, &block).await, StatusUTXOValid);
    }
    assert_eq!(submit(&control, &forged).await, StatusUTXOValid);
    assert_eq!(control.get_sink(), forged.hash());
    control.shutdown(control_workers);

    assert_eq!(submit(&receiver, &forged).await, StatusDisqualifiedFromChain);
    assert_eq!(receiver.get_sink(), tip);

    // A field naming another point on the same chain is rejected too.
    let mut relabelled = honest;
    relabelled.pruning_point = path[path.len() - 2];
    let relabelled_block = build_child(&producer, tip, index, 2_000 + index, miner(field_for(&relabelled)));
    assert_eq!(submit(&receiver, &relabelled_block).await, StatusDisqualifiedFromChain);
    assert_eq!(receiver.get_sink(), tip);

    // The honest carrier, with miner data after the field, becomes the sink.
    let mut honest_extra = field_for(&honest);
    honest_extra.extend_from_slice(b"simnet-miner");
    let carrier = extend(&producer, &mut path, &mut claims, honest_extra).await;
    assert_eq!(submit(&receiver, &carrier).await, StatusUTXOValid);
    assert_eq!(receiver.get_sink(), carrier.hash());

    // A stale field (correct for an earlier parent) is rejected for a later child.
    let index = path.len() as u64;
    let stale = build_child(&producer, carrier.hash(), index, 3_000 + index, miner(field_for(&honest)));
    assert_eq!(submit(&receiver, &stale).await, StatusDisqualifiedFromChain);
    assert_eq!(receiver.get_sink(), carrier.hash());

    // Restart: the receiver's replay records survive and still decide.
    receiver.shutdown(receiver_workers);
    drop(receiver);
    let (sender, _notifications) = async_channel::unbounded();
    let reopened = TestConsensus::with_db(open_db(), &rule_config.to_builder().skip_adding_genesis().build(), sender);
    let reopened_workers = reopened.init();
    assert_eq!(reopened.get_sink(), carrier.hash());
    let after_carrier = checkpoint_at(genesis, &path, &claims);
    let mut forged_after = after_carrier;
    forged_after.paid += 1;
    forged_after.deferred -= forged_after.deferred.min(1);
    let index = path.len() as u64;
    let forged_after_restart = build_child(&producer, carrier.hash(), index, 4_000 + index, miner(field_for(&forged_after)));
    assert_eq!(submit(&reopened, &forged_after_restart).await, StatusDisqualifiedFromChain);
    let next = extend(&producer, &mut path, &mut claims, field_for(&after_carrier)).await;
    assert_eq!(submit(&reopened, &next).await, StatusUTXOValid);
    assert_eq!(reopened.get_sink(), next.hash());

    reopened.shutdown(reopened_workers);
    producer.shutdown(producer_workers);
}

#[tokio::test]
async fn simnet_rule_rejects_commitment_copied_from_a_sibling_branch() {
    let config = simnet_config();
    let rule_config = config.to_builder().enable_simnet_issuance_commitment_rule().build();
    let genesis = config.genesis.hash;

    let producer_a = TestConsensus::new(&config);
    let workers_a = producer_a.init();
    let receiver = TestConsensus::new(&rule_config);
    let receiver_workers = receiver.init();

    let mut path = vec![genesis];
    let mut claims = Vec::new();
    let mut history = Vec::new();
    for _ in 0..3 {
        let block = extend(&producer_a, &mut path, &mut claims, vec![]).await;
        assert_eq!(submit(&receiver, &block).await, StatusUTXOValid);
        history.push(block);
    }

    // Branch B replays the shared history on its own producer, then forks.
    let producer_b = TestConsensus::new(&config);
    let workers_b = producer_b.init();
    let mut path_b = vec![genesis];
    let mut claims_b = Vec::new();
    for block in &history {
        claims_b.extend(insert_and_attribute(&producer_b, &mut path_b, block).await.claims);
    }
    let index = path_b.len() as u64;
    let fork_b = build_child(&producer_b, *path_b.last().unwrap(), index, 7_000 + index, miner(vec![]));
    claims_b.extend(insert_and_attribute(&producer_b, &mut path_b, &fork_b).await.claims);

    let fork_a = extend(&producer_a, &mut path, &mut claims, vec![]).await;
    assert_ne!(fork_a.hash(), fork_b.hash());
    let checkpoint_a = checkpoint_at(genesis, &path, &claims);
    let checkpoint_b = checkpoint_at(genesis, &path_b, &claims_b);
    assert_ne!(checkpoint_a.commitment(), checkpoint_b.commitment());

    assert_eq!(submit(&receiver, &fork_a).await, StatusUTXOValid);
    assert!(submit(&receiver, &fork_b).await.has_block_body());

    // On branch B, A's commitment is wrong even though it is honest for A.
    let index = path_b.len() as u64;
    let copied = build_child(&producer_b, fork_b.hash(), index, 8_000 + index, miner(field_for(&checkpoint_a)));
    assert_eq!(submit(&receiver, &copied).await, StatusDisqualifiedFromChain);
    // Equal-work siblings: either may be the sink, never the rejected child.
    assert!([fork_a.hash(), fork_b.hash()].contains(&receiver.get_sink()));

    // B's own commitment qualifies its child and reorganizes the receiver onto B.
    let carrier_b = build_child(&producer_b, fork_b.hash(), index, 9_000 + index, miner(field_for(&checkpoint_b)));
    assert_eq!(submit(&receiver, &carrier_b).await, StatusUTXOValid);
    assert_eq!(receiver.get_sink(), carrier_b.hash());
    assert_eq!(receiver.get_block_status(fork_b.hash()), Some(StatusUTXOValid));

    producer_b.shutdown(workers_b);
    receiver.shutdown(receiver_workers);
    producer_a.shutdown(workers_a);
}

#[test]
fn rule_setting_is_ignored_off_simnet() {
    let devnet = ConfigBuilder::new(DEVNET_PARAMS.clone()).enable_simnet_issuance_commitment_rule().build();
    assert!(devnet.simnet_issuance_commitment_rule);
    let consensus = TestConsensus::new(&devnet);
    assert!(!consensus.virtual_processor.simnet_issuance_rule_active());
    let simnet_default = TestConsensus::new(&simnet_config());
    assert!(!simnet_default.virtual_processor.simnet_issuance_rule_active());
}

// ---------------------------------------------------------------------------
// Adversarial review (2026-12-10). Each test pins one attack or failure mode.
// ---------------------------------------------------------------------------

mod adversarial {
    use super::*;
    use crate::model::stores::simnet_issuance_replay::{DbSimnetIssuanceReplayStore, SimnetIssuanceReplayRecord};
    use kaspa_consensus_core::issuance_checkpoint::ISSUANCE_COMMITMENT_FIELD_SIZE;
    use kaspa_database::{prelude::DB, registry::DatabaseStorePrefixes};
    use std::sync::Arc;

    fn record_key(block: Hash) -> Vec<u8> {
        let mut key = vec![DatabaseStorePrefixes::KascadeSimnetIssuanceReplay as u8];
        key.extend_from_slice(&block.as_bytes());
        key
    }

    fn write_record(db: &Arc<DB>, block: Hash, record: SimnetIssuanceReplayRecord) {
        let mut batch = rocksdb::WriteBatch::default();
        DbSimnetIssuanceReplayStore::new(db.clone()).insert_batch(&mut batch, block, record).unwrap();
        db.write(batch).unwrap();
    }

    /// A rule-off producer plus a rule-on receiver on a reopenable database,
    /// sharing `blocks` fieldless chain blocks.
    struct Fixture {
        genesis: Hash,
        producer: TestConsensus,
        producer_workers: Vec<std::thread::JoinHandle<()>>,
        path: Vec<Hash>,
        claims: Vec<IssuanceClaim>,
    }

    async fn fixture(config: &Config, receiver: &TestConsensus, blocks: usize) -> Fixture {
        let producer = TestConsensus::new(config);
        let producer_workers = producer.init();
        let mut path = vec![config.genesis.hash];
        let mut claims = Vec::new();
        for _ in 0..blocks {
            let block = extend(&producer, &mut path, &mut claims, vec![]).await;
            assert_eq!(submit(receiver, &block).await, StatusUTXOValid);
        }
        Fixture { genesis: config.genesis.hash, producer, producer_workers, path, claims }
    }

    impl Fixture {
        fn tip(&self) -> Hash {
            *self.path.last().unwrap()
        }
        fn honest(&self) -> IssuanceCheckpoint {
            checkpoint_at(self.genesis, &self.path, &self.claims)
        }
        fn child(&self, nonce: u64, extra: Vec<u8>) -> Block {
            build_child(&self.producer, self.tip(), self.path.len() as u64, nonce, miner(extra))
        }
        fn shutdown(self) {
            self.producer.shutdown(self.producer_workers);
        }
    }

    /// Malformed or misplaced encodings are not fields and are not checked;
    /// a well-formed wrong field is. Pins the "prefix only, v1 only" contract.
    #[tokio::test]
    async fn malformed_and_misplaced_encodings_are_unchecked_but_wrong_v1_is_rejected() {
        let config = simnet_config();
        let receiver = TestConsensus::new(&config.to_builder().enable_simnet_issuance_commitment_rule().build());
        let receiver_workers = receiver.init();
        let mut fx = fixture(&config, &receiver, 3).await;
        let bogus = honest_inflated(&fx.honest());
        let wire = IssuanceCommitmentField::from_checkpoint(&bogus).encode();

        // Each non-field encoding extends the chain and must qualify.
        let mut v2 = wire;
        v2[0] = 2;
        let mut shifted = vec![0u8];
        shifted.extend_from_slice(&wire);
        for extra in [wire[..ISSUANCE_COMMITMENT_FIELD_SIZE - 1].to_vec(), v2.to_vec(), shifted] {
            let block = extend(&fx.producer, &mut fx.path, &mut fx.claims, extra).await;
            assert_eq!(submit(&receiver, &block).await, StatusUTXOValid, "non-field bytes must not be interpreted");
        }
        // Only the full v1 prefix is a field, and a wrong one disqualifies.
        let wrong = fx.child(14, wire.to_vec());
        assert_eq!(submit(&receiver, &wrong).await, StatusDisqualifiedFromChain);

        // All-zero digest and an all-ones digest are ordinary wrong fields.
        let mut zero = [0u8; ISSUANCE_COMMITMENT_FIELD_SIZE];
        zero[0] = 1;
        assert_eq!(submit(&receiver, &fx.child(15, zero.to_vec())).await, StatusDisqualifiedFromChain);
        let mut ones = [0xffu8; ISSUANCE_COMMITMENT_FIELD_SIZE];
        ones[..2].copy_from_slice(&1u16.to_le_bytes());
        assert_eq!(submit(&receiver, &fx.child(16, ones.to_vec())).await, StatusDisqualifiedFromChain);

        // The honest chain continues past all of the above.
        let next = extend(&fx.producer, &mut fx.path, &mut fx.claims, vec![]).await;
        assert!(submit(&receiver, &next).await.is_utxo_valid_or_pending());
        receiver.shutdown(receiver_workers);
        fx.shutdown();
    }

    fn honest_inflated(honest: &IssuanceCheckpoint) -> IssuanceCheckpoint {
        let mut inflated = *honest;
        inflated.minted += 1;
        inflated.deferred += 1;
        inflated
    }

    /// Merged parallel blocks produce multi-claim settlements. Dropping or
    /// duplicating one merged reward source in the commitment is rejected.
    #[tokio::test]
    async fn merged_parallel_blocks_are_replayed_and_claim_omission_is_rejected() {
        let config = simnet_config();
        let receiver = TestConsensus::new(&config.to_builder().enable_simnet_issuance_commitment_rule().build());
        let receiver_workers = receiver.init();
        let mut fx = fixture(&config, &receiver, 3).await;
        let tip = fx.tip();
        let index = fx.path.len() as u64;

        // A is selected; O is a parallel sibling with a smaller hash, so A wins ties.
        let a = fx.child(100, vec![]);
        let mut nonce = 200;
        let o = loop {
            let candidate = build_child(&fx.producer, tip, index, nonce, miner(vec![0x4f]));
            if candidate.hash() < a.hash() {
                break candidate;
            }
            nonce += 1;
        };
        fx.claims.extend(insert_and_attribute(&fx.producer, &mut fx.path, &a).await.claims);
        assert!(fx.producer.validate_and_insert_block(o.clone()).virtual_state_task.await.unwrap().has_block_body());
        assert_eq!(fx.producer.get_sink(), a.hash());
        for block in [&a, &o] {
            assert!(submit(&receiver, block).await.has_block_body());
        }
        assert_eq!(receiver.get_sink(), a.hash());

        // C merges A (selected) and O.
        let index = fx.path.len() as u64;
        let mut c = fx.producer.build_utxo_valid_block_with_parents(blockhash::NONE, vec![a.hash(), o.hash()], miner(vec![]), vec![]);
        c.header.timestamp = fx.producer.params().genesis.timestamp + index * fx.producer.params().target_time_per_block();
        c.header.nonce = index;
        c.header.finalize();
        let c = c.to_immutable();
        let batch = insert_and_attribute(&fx.producer, &mut fx.path, &c).await;
        assert_eq!(batch.claims.len(), 2, "C settles both merged blocks");
        let merged_o = batch.claims.iter().find(|claim| claim.reward_source == o.hash()).copied().unwrap();
        fx.claims.extend(batch.claims);
        assert_eq!(submit(&receiver, &c).await, StatusUTXOValid);

        let honest = fx.honest();
        let without_o: Vec<_> = fx.claims.iter().filter(|claim| claim.reward_source != o.hash()).copied().collect();
        let omitted = checkpoint_at(fx.genesis, &fx.path, &without_o);
        assert_ne!(omitted.commitment(), honest.commitment());
        assert_eq!(submit(&receiver, &fx.child(300, field_for(&omitted))).await, StatusDisqualifiedFromChain);

        // A duplicated reward source cannot even be derived into a checkpoint.
        let mut duplicated = fx.claims.clone();
        duplicated.push(merged_o);
        assert_eq!(
            IssuanceCheckpoint::derive_from_claims(fx.genesis, fx.tip(), MAX_SOMPI, &fx.path, &duplicated),
            Err(kaspa_consensus_core::issuance_checkpoint::VerificationError::DuplicateRewardSource)
        );

        let carrier = extend(&fx.producer, &mut fx.path, &mut fx.claims, field_for(&honest)).await;
        assert_eq!(submit(&receiver, &carrier).await, StatusUTXOValid);
        assert_eq!(receiver.get_sink(), carrier.hash());
        receiver.shutdown(receiver_workers);
        fx.shutdown();
    }

    /// Corrupt (undecodable) and duplicated replay records fail closed without
    /// panicking. Tampered-but-decodable records are a documented limit: the
    /// node trusts its own database, as it does for its UTXO set.
    #[tokio::test]
    async fn corrupted_replay_records_fail_closed_and_tampering_is_a_local_trust_limit() {
        let config = simnet_config();
        let rule_config = config.to_builder().enable_simnet_issuance_commitment_rule().build();
        let directory = kaspa_database::utils::get_kaspa_tempdir();
        let db = ConnBuilder::default().with_files_limit(10).with_db_path(directory.path().to_owned()).build().unwrap();
        let (sender, _notifications) = async_channel::unbounded();
        let receiver = TestConsensus::with_db(db.clone(), &rule_config, sender);
        let receiver_workers = receiver.init();
        let mut fx = fixture(&config, &receiver, 4).await;
        let honest = fx.honest();
        let victim = fx.path[2];

        // 1. Garbage bytes in a mid-chain record: honest field rejected, no panic.
        let original = DbSimnetIssuanceReplayStore::new(db.clone()).get(victim).unwrap().unwrap();
        db.put(record_key(victim), [0xde, 0xad]).unwrap();
        assert!(DbSimnetIssuanceReplayStore::new(db.clone()).get(victim).is_err());
        assert_eq!(submit(&receiver, &fx.child(400, field_for(&honest))).await, StatusDisqualifiedFromChain);

        // 2. A duplicated reward source in a decodable record: fail closed.
        let first = fx.claims[0];
        let duplicate = IssuanceClaim { settlement_block: victim, selected_index: original.selected_index, ..first };
        let mut victim_claims: Vec<_> = original.claims(victim).collect();
        victim_claims.push(duplicate);
        write_record(
            &db,
            victim,
            SimnetIssuanceReplayRecord::from_attributed(
                victim,
                original.selected_parent,
                original.selected_index,
                &victim_claims,
                None,
            )
            .unwrap(),
        );
        assert_eq!(submit(&receiver, &fx.child(401, field_for(&honest))).await, StatusDisqualifiedFromChain);

        // 2b. A corrupted parent link forming a cycle terminates and fails closed.
        let looping = SimnetIssuanceReplayRecord::from_attributed(victim, fx.path[3], original.selected_index, &[], None).unwrap();
        write_record(&db, victim, looping);
        assert_eq!(submit(&receiver, &fx.child(404, field_for(&honest))).await, StatusDisqualifiedFromChain);

        // 3. Inflated but self-consistent record: honest field rejected, and a
        //    field matching the tampered replay accepted. Local trust only.
        let mut inflated_claims: Vec<_> = original.claims(victim).collect();
        inflated_claims[0].minted += 7;
        write_record(
            &db,
            victim,
            SimnetIssuanceReplayRecord::from_attributed(
                victim,
                original.selected_parent,
                original.selected_index,
                &inflated_claims,
                None,
            )
            .unwrap(),
        );
        assert_eq!(submit(&receiver, &fx.child(402, field_for(&honest))).await, StatusDisqualifiedFromChain);
        let mut tampered_claims = fx.claims.clone();
        let at = tampered_claims.iter().position(|claim| *claim == original.claims(victim).next().unwrap()).unwrap();
        tampered_claims[at].minted += 7;
        let tampered = checkpoint_at(fx.genesis, &fx.path, &tampered_claims);
        let accepted_forgery = fx.child(403, field_for(&tampered));
        assert_eq!(submit(&receiver, &accepted_forgery).await, StatusUTXOValid, "documented limit: local DB is trusted");

        // 4. Restoring the record restores honest verification on the next child.
        write_record(&db, victim, original);
        let next = extend(&fx.producer, &mut fx.path, &mut fx.claims, field_for(&honest)).await;
        assert_ne!(next.hash(), accepted_forgery.hash());
        assert!(submit(&receiver, &next).await.has_block_body());
        receiver.shutdown(receiver_workers);
        fx.shutdown();
    }

    /// An undecodable record at the selected parent must not crash the
    /// virtual processor. Fieldless children stay valid; fields fail closed.
    #[tokio::test]
    async fn corrupt_selected_parent_record_does_not_crash_validation() {
        let config = simnet_config();
        let rule_config = config.to_builder().enable_simnet_issuance_commitment_rule().build();
        let directory = kaspa_database::utils::get_kaspa_tempdir();
        let db = ConnBuilder::default().with_files_limit(10).with_db_path(directory.path().to_owned()).build().unwrap();
        let (sender, _notifications) = async_channel::unbounded();
        let receiver = TestConsensus::with_db(db.clone(), &rule_config, sender);
        let receiver_workers = receiver.init();
        let mut fx = fixture(&config, &receiver, 3).await;
        db.put(record_key(fx.tip()), [0xba, 0xd0]).unwrap();
        assert_eq!(submit(&receiver, &fx.child(700, field_for(&fx.honest()))).await, StatusDisqualifiedFromChain);
        let fieldless = extend(&fx.producer, &mut fx.path, &mut fx.claims, vec![]).await;
        assert_eq!(submit(&receiver, &fieldless).await, StatusUTXOValid);
        receiver.shutdown(receiver_workers);
        fx.shutdown();
    }

    /// Enabling the rule on a database that ran without it leaves no replay
    /// history. The node must fail closed on every field and never panic, and
    /// fieldless blocks must keep flowing.
    #[tokio::test]
    async fn enabling_the_rule_on_an_existing_database_fails_closed() {
        let config = simnet_config();
        let directory = kaspa_database::utils::get_kaspa_tempdir();
        let open_db = || ConnBuilder::default().with_files_limit(10).with_db_path(directory.path().to_owned()).build().unwrap();
        let (sender, _notifications) = async_channel::unbounded();
        let plain = TestConsensus::with_db(open_db(), &config, sender);
        let plain_workers = plain.init();
        let mut fx = fixture(&config, &plain, 3).await;
        plain.shutdown(plain_workers);
        drop(plain);

        let rule_config = config.to_builder().enable_simnet_issuance_commitment_rule().skip_adding_genesis().build();
        let (sender, _notifications) = async_channel::unbounded();
        let receiver = TestConsensus::with_db(open_db(), &rule_config, sender);
        let receiver_workers = receiver.init();
        assert_eq!(submit(&receiver, &fx.child(500, field_for(&fx.honest()))).await, StatusDisqualifiedFromChain);
        for _ in 0..2 {
            let block = extend(&fx.producer, &mut fx.path, &mut fx.claims, vec![]).await;
            assert_eq!(submit(&receiver, &block).await, StatusUTXOValid);
        }
        assert_eq!(submit(&receiver, &fx.child(501, field_for(&fx.honest()))).await, StatusDisqualifiedFromChain);
        receiver.shutdown(receiver_workers);
        fx.shutdown();
    }

    /// Real (non-archival) pruning deletes block bodies below the pruning point.
    /// Replay records carry their own selected-parent link, so a node that has
    /// replayed from genesis keeps verifying, and forgeries stay rejected.
    #[tokio::test]
    async fn real_pruning_keeps_verifying_from_self_contained_replay_records() {
        let config = ConfigBuilder::new(SIMNET_PARAMS.clone())
            .edit_consensus_params(|params| {
                params.blockrate.coinbase_maturity = 2;
                params.blockrate.finality_depth = 3;
                params.blockrate.pruning_depth = 12;
                params.skip_proof_of_work = true;
            })
            .build();
        let receiver = TestConsensus::new(&config.to_builder().enable_simnet_issuance_commitment_rule().build());
        let receiver_workers = receiver.init();
        let mut fx = fixture(&config, &receiver, 60).await;
        // Pruning is asynchronous; wait until it has caught up with the sink before
        // asserting on what it deleted (CI failed here when it lagged).
        receiver.wait_for_pruning_to_settle(std::time::Duration::from_secs(120));
        let pruning_point = receiver.pruning_point();
        let pp_index = fx.path.iter().position(|hash| *hash == pruning_point).unwrap();
        assert!(pp_index > 20, "pruning point must have advanced well past the early chain");
        assert!(receiver.get_block(fx.path[1]).is_err(), "early bodies must actually be pruned");

        let honest = fx.honest();
        assert_eq!(submit(&receiver, &fx.child(600, field_for(&honest_inflated(&honest)))).await, StatusDisqualifiedFromChain);
        let carrier = extend(&fx.producer, &mut fx.path, &mut fx.claims, field_for(&honest)).await;
        assert_eq!(submit(&receiver, &carrier).await, StatusUTXOValid);
        receiver.shutdown(receiver_workers);
        fx.shutdown();
    }
}

// Independent review of PR #178 (separate author). See
// docs/development/PHASE6_H2_INDEPENDENT_REVIEW_2026-12-10.md.
#[path = "simnet_issuance_independent_review_tests.rs"]
mod independent_review;
