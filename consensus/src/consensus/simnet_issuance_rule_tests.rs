//! Owner decision H-2: Simnet exercises for the isolated issuance commitment rule.
//!
//! Producers run without the rule and only build blocks. Receivers run with the
//! rule and see nothing but the blocks themselves. Every expected checkpoint is
//! derived by the producer's own attribution, independently of the receiver's
//! replay records.

use super::test_consensus::TestConsensus;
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
