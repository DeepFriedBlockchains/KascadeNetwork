//! Independent review of PR #178 (owner decision H-2), written by a reviewer
//! who did not author the rule. Findings: see
//! `docs/development/PHASE6_H2_INDEPENDENT_REVIEW_2026-12-10.md`.
//!
//! Three groups:
//! - Coverage the author listed as untested, now exercised on a real chain:
//!   red merges, non-DAA merges, and live developer-fee accrual and payout.
//! - Defects (`R-*`). These tests assert the behaviour the owner's requirements
//!   call for and FAIL on head 74f449b. They are `#[ignore]`d so the suite stays
//!   green; run them with `--ignored` to reproduce.
//! - V2 acceptance (mandatory carriage), also `#[ignore]`d until implemented.

use super::*;
use crate::model::stores::simnet_issuance_replay::DbSimnetIssuanceReplayStore;
use kaspa_consensus_core::{config::params::ForkActivation, issuance_checkpoint::DeveloperPayoutRelease};
use kaspa_database::{prelude::DB, registry::DatabaseStorePrefixes};
use std::sync::Arc;

fn record_key(block: Hash) -> Vec<u8> {
    let mut key = vec![DatabaseStorePrefixes::KascadeSimnetIssuanceReplay as u8];
    key.extend_from_slice(&block.as_bytes());
    key
}

fn rule(config: &Config) -> Config {
    config.to_builder().enable_simnet_issuance_commitment_rule().build()
}

/// Settlement attributed by the producer for a block it has just inserted on top
/// of its selected tip, including the dev-fee balance carried in and out. This is
/// computed from the producer's consensus state only, never from the receiver's
/// replay records.
struct Attributed {
    claims: Vec<IssuanceClaim>,
    release: Option<DeveloperPayoutRelease>,
    reds: Vec<Hash>,
    non_daa: Vec<Hash>,
}

async fn insert_and_attribute_full(producer: &TestConsensus, path: &mut Vec<Hash>, block: &Block) -> Attributed {
    let pending = producer.lkg_virtual_state.load_full();
    let selected_parent = *path.last().unwrap();
    assert_eq!(pending.ghostdag_data.selected_parent, selected_parent);
    let deferred_before = producer.virtual_processor().dev_accrued_for_tests(selected_parent);
    assert_eq!(producer.validate_and_insert_block(block.clone()).virtual_state_task.await.unwrap(), StatusUTXOValid);
    assert_eq!(producer.get_sink(), block.hash());
    let dev_accrued = producer.virtual_processor().dev_accrued_for_tests(block.hash());
    let coinbase = CoinbaseTransactionTemplate { tx: block.transactions[0].clone(), has_red_reward: false, dev_accrued };
    let context = crate::processes::coinbase::CoinbaseClaimContext {
        settlement_block: block.hash(),
        selected_index: path.len() as u64,
        daa_score: block.header.daa_score,
        deferred_before,
    };
    let batch = producer
        .services
        .coinbase_manager
        .attribute_settlement_claims(&coinbase, &pending.ghostdag_data, &pending.mergeset_rewards, &pending.mergeset_non_daa, context)
        .expect("producer attribution of a consensus-valid coinbase");
    path.push(block.hash());
    Attributed {
        claims: batch.claims,
        release: batch.deferred_payout,
        reds: pending.ghostdag_data.mergeset_reds.to_vec(),
        non_daa: pending.mergeset_non_daa.iter().copied().collect(),
    }
}

fn block_with_parents(producer: &TestConsensus, parents: Vec<Hash>, index: u64, nonce: u64, extra: Vec<u8>) -> Block {
    let mut block = producer.build_utxo_valid_block_with_parents(blockhash::NONE, parents, miner(extra), vec![]);
    block.header.timestamp = producer.params().genesis.timestamp + index * producer.params().target_time_per_block();
    block.header.nonce = nonce;
    block.header.finalize();
    block.to_immutable()
}

struct Chain {
    genesis: Hash,
    path: Vec<Hash>,
    claims: Vec<IssuanceClaim>,
    releases: Vec<DeveloperPayoutRelease>,
}

impl Chain {
    fn new(genesis: Hash) -> Self {
        Self { genesis, path: vec![genesis], claims: vec![], releases: vec![] }
    }
    fn tip(&self) -> Hash {
        *self.path.last().unwrap()
    }
    fn index(&self) -> u64 {
        self.path.len() as u64
    }
    fn absorb(&mut self, attributed: &Attributed) {
        self.claims.extend(attributed.claims.iter().copied());
        self.releases.extend(attributed.release);
    }
    fn honest(&self) -> IssuanceCheckpoint {
        IssuanceCheckpoint::derive_from_settlements(self.genesis, self.tip(), MAX_SOMPI, &self.path, &self.claims, &self.releases)
            .unwrap()
    }
    /// Extend the producer's selected chain by one fieldless block and deliver it.
    async fn extend(&mut self, producer: &TestConsensus, receiver: &TestConsensus, extra: Vec<u8>) -> Block {
        let block = block_with_parents(producer, vec![self.tip()], self.index(), self.index(), extra);
        let attributed = insert_and_attribute_full(producer, &mut self.path, &block).await;
        self.absorb(&attributed);
        assert_eq!(submit(receiver, &block).await, StatusUTXOValid);
        block
    }
}

// ---------------------------------------------------------------------------
// Coverage the author marked "not tested"
// ---------------------------------------------------------------------------

/// Red merges (k = 0 makes every parallel block red) and a red block outside
/// the DAA window: the red DAA block's subsidy is a claim settled by the merging
/// block, the non-DAA block's subsidy is never claimed, and the rule verifies
/// the honest commitment and rejects one that wrongly claims the non-DAA subsidy.
#[tokio::test]
async fn red_and_non_daa_merges_settle_and_verify_on_a_live_chain() {
    let config = ConfigBuilder::new(SIMNET_PARAMS.clone())
        .edit_consensus_params(|params| {
            params.blockrate.coinbase_maturity = 2;
            params.blockrate.ghostdag_k = 0;
            params.blockrate.difficulty_sample_rate = 1;
            params.difficulty_window_size = 4;
            params.min_difficulty_window_size = 2;
            params.skip_proof_of_work = true;
        })
        .build();
    let producer = TestConsensus::new(&config);
    let producer_workers = producer.init();
    let receiver = TestConsensus::new(&rule(&config));
    let receiver_workers = receiver.init();
    let mut chain = Chain::new(config.genesis.hash);

    for _ in 0..2 {
        chain.extend(&producer, &receiver, vec![]).await;
    }
    // Stale side block off path[1], merged much later: red and outside the DAA window.
    let stale = block_with_parents(&producer, vec![chain.path[1]], 2, 9_000, vec![0x53]);
    for _ in 0..10 {
        chain.extend(&producer, &receiver, vec![]).await;
    }
    // Parallel sibling of the tip that loses the tie: red, inside the DAA window.
    let tip = chain.tip();
    let a = block_with_parents(&producer, vec![tip], chain.index(), 100, vec![]);
    let mut nonce = 200;
    let sibling = loop {
        let candidate = block_with_parents(&producer, vec![tip], chain.index(), nonce, vec![0x4f]);
        if candidate.hash() < a.hash() {
            break candidate;
        }
        nonce += 1;
    };
    let attributed = insert_and_attribute_full(&producer, &mut chain.path, &a).await;
    chain.absorb(&attributed);
    for block in [&a, &sibling, &stale] {
        assert!(producer.validate_and_insert_block(block.clone()).virtual_state_task.await.unwrap().has_block_body());
        assert!(submit(&receiver, block).await.has_block_body());
    }
    assert_eq!(receiver.get_sink(), a.hash());

    // C merges the selected tip, the red sibling and the stale red non-DAA block.
    let merger = block_with_parents(&producer, vec![a.hash(), sibling.hash(), stale.hash()], chain.index(), chain.index(), vec![]);
    let attributed = insert_and_attribute_full(&producer, &mut chain.path, &merger).await;
    assert!(attributed.reds.contains(&sibling.hash()) && attributed.reds.contains(&stale.hash()), "both side blocks are red");
    assert!(attributed.non_daa.contains(&stale.hash()), "the stale block is outside the DAA window");
    assert!(!attributed.non_daa.contains(&sibling.hash()), "the sibling is inside the DAA window");
    assert!(attributed.claims.iter().any(|claim| claim.reward_source == sibling.hash()), "red DAA subsidy is claimed");
    assert!(!attributed.claims.iter().any(|claim| claim.reward_source == stale.hash()), "non-DAA subsidy is never claimed");
    chain.absorb(&attributed);
    assert_eq!(submit(&receiver, &merger).await, StatusUTXOValid);

    let honest = chain.honest();
    // Wrongly claiming the non-DAA block's subsidy (balanced: minted and paid) is rejected.
    let mut over_claimed = chain.claims.clone();
    let sibling_claim = *attributed.claims.iter().find(|claim| claim.reward_source == sibling.hash()).unwrap();
    over_claimed.push(IssuanceClaim { reward_source: stale.hash(), ..sibling_claim });
    let forged = IssuanceCheckpoint::derive_from_settlements(
        chain.genesis,
        chain.tip(),
        MAX_SOMPI,
        &chain.path,
        &over_claimed,
        &chain.releases,
    )
    .unwrap();
    assert_ne!(forged.commitment(), honest.commitment());
    let forged_block = block_with_parents(&producer, vec![chain.tip()], chain.index(), 7_000, field_for(&forged));
    assert_eq!(submit(&receiver, &forged_block).await, StatusDisqualifiedFromChain);
    // Dropping the red sibling's claim is rejected too.
    let without_red: Vec<_> = chain.claims.iter().filter(|claim| claim.reward_source != sibling.hash()).copied().collect();
    let dropped =
        IssuanceCheckpoint::derive_from_settlements(chain.genesis, chain.tip(), MAX_SOMPI, &chain.path, &without_red, &chain.releases)
            .unwrap();
    let dropped_block = block_with_parents(&producer, vec![chain.tip()], chain.index(), 7_001, field_for(&dropped));
    assert_eq!(submit(&receiver, &dropped_block).await, StatusDisqualifiedFromChain);
    // The honest carrier qualifies.
    let carrier = chain.extend(&producer, &receiver, field_for(&honest)).await;
    assert_eq!(receiver.get_sink(), carrier.hash());

    receiver.shutdown(receiver_workers);
    producer.shutdown(producer_workers);
}

/// Live developer-fee accrual with periodic payouts (Simnet ships with the dev
/// fee disabled, so the PR never exercised a real release). Checks that:
/// - releases are attributed on payout blocks and the rule accepts the honest
///   commitment across several payouts;
/// - the replayed `deferred` balance equals the consensus dev-fee accrual store
///   at every chain block (an independent cross-check the rule could enforce);
/// - omitting a release, or moving it into miner `paid`, is rejected.
#[tokio::test]
async fn live_dev_fee_accrual_and_payouts_verify_and_match_consensus_accrual() {
    let config = ConfigBuilder::new(SIMNET_PARAMS.clone())
        .edit_consensus_params(|params| {
            params.blockrate.coinbase_maturity = 2;
            params.skip_proof_of_work = true;
            params.dev_fee_permille = 100;
            params.dev_fee_recipient = Some([7u8; 43]);
            params.dev_fee_accrual_activation = ForkActivation::always();
            params.dev_fee_payout_interval = 3;
        })
        .build();
    let producer = TestConsensus::new(&config);
    let producer_workers = producer.init();
    let directory = kaspa_database::utils::get_kaspa_tempdir();
    let (receiver, receiver_workers, _db) = rule_receiver_on_disk(&config, directory.path()).await;
    let mut chain = Chain::new(config.genesis.hash);

    for _ in 0..11 {
        chain.extend(&producer, &receiver, vec![]).await;
        let honest = chain.honest();
        assert_eq!(
            honest.deferred,
            receiver.virtual_processor().dev_accrued_for_tests(chain.tip()),
            "replayed deferred balance must equal consensus dev-fee accrual"
        );
        // Conservation: everything minted is either paid or still deferred.
        assert_eq!(honest.paid + honest.deferred, honest.minted);
    }
    assert!(chain.releases.len() >= 2, "expected several dev-fee payouts, got {}", chain.releases.len());
    assert!(chain.claims.iter().all(|claim| claim.paid < claim.minted), "every claim carries a dev cut");

    let honest = chain.honest();
    assert!(honest.deferred > 0, "tip must hold an undistributed dev-fee balance");
    // Omitting the most recent release is rejected.
    let fewer = &chain.releases[..chain.releases.len() - 1];
    let omitted =
        IssuanceCheckpoint::derive_from_settlements(chain.genesis, chain.tip(), MAX_SOMPI, &chain.path, &chain.claims, fewer).unwrap();
    let block = block_with_parents(&producer, vec![chain.tip()], chain.index(), 8_000, field_for(&omitted));
    assert_eq!(submit(&receiver, &block).await, StatusDisqualifiedFromChain);
    // Re-labelling the dev cut as miner payout (no deferral) is rejected.
    let mut no_cut = honest;
    no_cut.paid = no_cut.minted;
    no_cut.deferred = 0;
    let block = block_with_parents(&producer, vec![chain.tip()], chain.index(), 8_001, field_for(&no_cut));
    assert_eq!(submit(&receiver, &block).await, StatusDisqualifiedFromChain);
    // The honest carrier qualifies.
    let carrier = chain.extend(&producer, &receiver, field_for(&honest)).await;
    assert_eq!(receiver.get_sink(), carrier.hash());

    receiver.shutdown(receiver_workers);
    producer.shutdown(producer_workers);
}

// ---------------------------------------------------------------------------
// Defects. Each asserts the required behaviour and fails on 74f449b.
// ---------------------------------------------------------------------------

async fn rule_receiver_on_disk(
    config: &Config,
    directory: &std::path::Path,
) -> (TestConsensus, Vec<std::thread::JoinHandle<()>>, Arc<DB>) {
    let db = ConnBuilder::default().with_files_limit(10).with_db_path(directory.to_owned()).build().unwrap();
    let (sender, _notifications) = async_channel::unbounded();
    let receiver = TestConsensus::with_db(db.clone(), &rule(config), sender);
    let workers = receiver.init();
    (receiver, workers, db)
}

/// R-1. One unreadable record at the selected parent, seen while a FIELDLESS
/// child is validated, silently drops that child's record (`.ok().flatten()`),
/// and therefore every descendant's record, forever. Restoring the damaged
/// record does not help: honest commitments are rejected for the rest of the
/// chain, with no error, log or recovery path. Required: corruption detection
/// and a recovery procedure (owner H-2 approval, 10:01 UTC Dec 10).
#[tokio::test]
#[ignore = "R-1 defect on 74f449b: a single corrupt parent record permanently severs replay"]
async fn r1_restored_parent_record_restores_verification_of_later_commitments() {
    let config = simnet_config();
    let directory = kaspa_database::utils::get_kaspa_tempdir();
    let (receiver, receiver_workers, db) = rule_receiver_on_disk(&config, directory.path()).await;
    let producer = TestConsensus::new(&config);
    let producer_workers = producer.init();
    let mut chain = Chain::new(config.genesis.hash);
    for _ in 0..3 {
        chain.extend(&producer, &receiver, vec![]).await;
    }
    let damaged = chain.tip();
    let original = db.get(record_key(damaged)).unwrap().expect("tip record exists");
    db.put(record_key(damaged), [0xba, 0xd0]).unwrap();
    // A fieldless child arrives while the parent record is unreadable. It is valid.
    chain.extend(&producer, &receiver, vec![]).await;
    // The operator restores the record (e.g. from backup / repair).
    db.put(record_key(damaged), original).unwrap();
    assert!(DbSimnetIssuanceReplayStore::new(db.clone()).get(damaged).unwrap().is_some());
    // Every node with an intact database accepts this honest carrier.
    let carrier = block_with_parents(&producer, vec![chain.tip()], chain.index(), 9_100, field_for(&chain.honest()));
    assert_eq!(submit(&receiver, &carrier).await, StatusUTXOValid, "honest commitment after repair");
    receiver.shutdown(receiver_workers);
    producer.shutdown(producer_workers);
}

/// R-2. A local storage fault while validating an honest field-carrying block
/// becomes a permanent consensus verdict: the block is marked
/// `StatusDisqualifiedFromChain` and stays so after the fault is repaired, while
/// every healthy rule node accepts it. A local I/O or decode error is not
/// evidence that the block is invalid; it must not be cached as invalidity
/// (fail-stop, or leave the block unresolved and retry).
#[tokio::test]
#[ignore = "R-2 defect on 74f449b: a transient local error permanently disqualifies an honest block"]
async fn r2_local_replay_fault_does_not_permanently_disqualify_an_honest_block() {
    let config = simnet_config();
    let directory = kaspa_database::utils::get_kaspa_tempdir();
    let (receiver, receiver_workers, db) = rule_receiver_on_disk(&config, directory.path()).await;
    let producer = TestConsensus::new(&config);
    let producer_workers = producer.init();
    let mut chain = Chain::new(config.genesis.hash);
    for _ in 0..3 {
        chain.extend(&producer, &receiver, vec![]).await;
    }
    let damaged = chain.tip();
    let original = db.get(record_key(damaged)).unwrap().unwrap();
    let carrier = block_with_parents(&producer, vec![chain.tip()], chain.index(), 9_200, field_for(&chain.honest()));
    db.put(record_key(damaged), [0xba, 0xd0]).unwrap();
    let during_fault = submit(&receiver, &carrier).await;
    db.put(record_key(damaged), original).unwrap();
    // The producer (rule off) accepts the honest carrier, as every healthy node does.
    assert_eq!(producer.validate_and_insert_block(carrier.clone()).virtual_state_task.await.unwrap(), StatusUTXOValid);
    // After repair the same honest block must be able to become the sink.
    let child = block_with_parents(&producer, vec![carrier.hash()], chain.index() + 1, 9_201, vec![]);
    assert!(submit(&receiver, &child).await.has_block_body());
    assert_eq!(
        receiver.get_block_status(carrier.hash()).unwrap(),
        StatusUTXOValid,
        "honest block was {during_fault:?} during the fault and must not stay disqualified after repair"
    );
    receiver.shutdown(receiver_workers);
    producer.shutdown(producer_workers);
}

// ---------------------------------------------------------------------------
// V2 acceptance (owner approval 10:01 UTC Dec 10): mandatory commitments.
// ---------------------------------------------------------------------------

/// With the experimental rule enabled, a chain block without a commitment, or
/// with a truncated or unsupported-version one, must be rejected.
#[tokio::test]
#[ignore = "V2 acceptance: mandatory carriage is approved but not implemented on 74f449b"]
async fn v2_missing_truncated_or_unsupported_commitments_are_rejected() {
    let config = simnet_config();
    let producer = TestConsensus::new(&config);
    let producer_workers = producer.init();
    let receiver = TestConsensus::new(&rule(&config));
    let receiver_workers = receiver.init();
    // Note: under mandatory carriage this fixture itself must carry fields; the
    // first block checks the genesis-only commitment.
    let chain = Chain::new(config.genesis.hash);
    let honest = chain.honest();
    let wire = field_for(&honest);
    let mut unsupported = wire.clone();
    unsupported[0] = 2;
    for (nonce, extra) in [(1, vec![]), (2, wire[..wire.len() - 1].to_vec()), (3, unsupported)] {
        let block = block_with_parents(&producer, vec![chain.tip()], chain.index(), nonce, extra);
        assert_eq!(submit(&receiver, &block).await, StatusDisqualifiedFromChain, "case {nonce}");
    }
    receiver.shutdown(receiver_workers);
    producer.shutdown(producer_workers);
}
