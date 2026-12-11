//! Real-GHOSTDAG tests of reward accounting under the finite-emission gate (M-7).
//!
//! Every test activates the finite-emission correction on a *test-only copy* of Simnet. No
//! shipped network parameters change. The blocks are built by the consensus block builder and
//! validated by the full body/virtual pipeline, so the coinbases checked here are the ones
//! consensus itself expects and accepts.

use super::test_consensus::TestConsensus;
use crate::{
    model::stores::ghostdag::GhostdagStoreReader,
    processes::{
        emission_candidate::{cumulative_kazmi, subsidy_kazmi},
        reward_accounting::{BlueRewardSlot, mergeset_blue_slots},
    },
};
use kaspa_consensus_core::{
    BlockHashSet,
    api::ConsensusApi,
    block::Block,
    coinbase::MinerData,
    config::{
        Config, ConfigBuilder,
        params::{FiniteEmissionParams, RewardSlotRule, SIMNET_PARAMS},
    },
    header::Header,
    tx::{ScriptPublicKey, ScriptVec},
};
use kaspa_database::prelude::ConnBuilder;
use kaspa_hashes::Hash;
use std::collections::{BTreeMap, HashMap, HashSet};

const ORDINAL: RewardSlotRule = RewardSlotRule::MergesetBlueOrdinal { base_blue_score: 0 };

fn developer() -> ScriptPublicKey {
    ScriptPublicKey::new(0, ScriptVec::from_slice(&[0xde; 34]))
}

fn community() -> ScriptPublicKey {
    ScriptPublicKey::new(0, ScriptVec::from_slice(&[0xc0; 34]))
}

fn miner(n: u64) -> MinerData {
    let mut bytes = vec![0x51u8; 34];
    bytes[..8].copy_from_slice(&n.to_le_bytes());
    MinerData::new(ScriptPublicKey::new(0, ScriptVec::from_slice(&bytes)), vec![])
}

fn config(slot_rule: RewardSlotRule, k: u16) -> Config {
    ConfigBuilder::new(SIMNET_PARAMS.clone())
        .edit_consensus_params(|params| {
            params.blockrate.ghostdag_k = k;
            params.finite_emission = FiniteEmissionParams {
                activation_daa_score: Some(0),
                developer_destination: Some(developer()),
                community_destination: Some(community()),
                slot_rule,
            };
        })
        .build()
}

struct Dag {
    tc: TestConsensus,
    next: u64,
    headers: HashMap<Hash, Header>,
    numbers: HashMap<Hash, u64>,
}

impl Dag {
    fn new(tc: TestConsensus) -> Self {
        Self { tc, next: 1, headers: HashMap::new(), numbers: HashMap::new() }
    }

    async fn add(&mut self, parents: Vec<Hash>) -> Hash {
        let n = self.next;
        self.next += 1;
        let hash = Hash::from_u64_word(1_000_000 + n);
        let block: Block = self.tc.build_utxo_valid_block_with_parents(hash, parents, miner(n), vec![]).to_immutable();
        self.headers.insert(hash, (*block.header).clone());
        self.numbers.insert(hash, n);
        self.tc.validate_and_insert_block(block).virtual_state_task.await.expect("block must be valid");
        hash
    }

    async fn chain(&mut self, mut tip: Hash, length: usize) -> Hash {
        for _ in 0..length {
            tip = self.add(vec![tip]).await;
        }
        tip
    }

    /// Selected chain from the sink back to (excluding) genesis, oldest first.
    fn selected_chain(&self) -> Vec<Hash> {
        let genesis = self.tc.params().genesis.hash;
        let store = self.tc.ghostdag_store();
        let mut chain = vec![];
        let mut current = self.tc.get_sink();
        while current != genesis {
            chain.push(current);
            current = store.get_selected_parent(current).unwrap();
        }
        chain.reverse();
        chain
    }

    /// Ordinal slot ownership along the current selected chain (every blue paid by a chain block).
    fn chain_slots(&self) -> Vec<BlueRewardSlot> {
        let store = self.tc.ghostdag_store();
        self.selected_chain()
            .into_iter()
            .flat_map(|block| mergeset_blue_slots(0, &store.get_data(block).unwrap(), &BlockHashSet::default()).unwrap())
            .collect()
    }

    fn red_count_on_chain(&self) -> usize {
        let store = self.tc.ghostdag_store();
        self.selected_chain().into_iter().map(|block| store.get_data(block).unwrap().mergeset_reds.len()).sum()
    }

    fn sink_blue_score(&self) -> u64 {
        self.tc.ghostdag_store().get_blue_score(self.tc.get_sink()).unwrap()
    }
}

/// Coinbase value in the virtual UTXO set: (total, developer, community, by script).
fn virtual_issuance(tc: &TestConsensus) -> (u128, u128, u128, HashMap<ScriptPublicKey, u128>) {
    let utxos = tc.get_virtual_utxos(None, usize::MAX, false);
    let (mut total, mut dev, mut kcf) = (0u128, 0u128, 0u128);
    let mut by_script = HashMap::<ScriptPublicKey, u128>::new();
    for (_, entry) in utxos {
        assert!(entry.is_coinbase, "these DAGs carry no transactions, so every UTXO is a coinbase output");
        total += entry.amount as u128;
        if entry.script_public_key == developer() {
            dev += entry.amount as u128;
        } else if entry.script_public_key == community() {
            kcf += entry.amount as u128;
        }
        *by_script.entry(entry.script_public_key.clone()).or_default() += entry.amount as u128;
    }
    (total, dev, kcf, by_script)
}

/// Assert the ordinal invariants on the current selected chain and return its blue score.
fn assert_ordinal_invariants(dag: &Dag) -> u64 {
    let slots = dag.chain_slots();
    let blue_score = dag.sink_blue_score();
    // Ownership: ordinals along the chain are exactly 0..blue_score(sink), each owned once.
    assert_eq!(slots.iter().map(|s| s.ordinal).collect::<Vec<_>>(), (0..blue_score).collect::<Vec<_>>());
    let sources: HashSet<Hash> = slots.iter().map(|s| s.source).collect();
    assert_eq!(sources.len(), slots.len(), "a block is paid at most once along a chain");

    // Conservation and cap: issuance equals the schedule prefix exactly, nothing more.
    let expected_total = cumulative_kazmi(blue_score - 1) as u128;
    let expected_dev: u128 = (1..blue_score).map(|unit| (subsidy_kazmi(unit - 1) / 10) as u128).sum();
    let (total, dev, kcf, _) = virtual_issuance(&dag.tc);
    assert_eq!(total, expected_total, "issuance must equal cumulative_kazmi(blue_score(sink) - 1)");
    assert_eq!(dev, expected_dev, "bootstrap developer share is floor(subsidy * 10 / 100) per unit");
    assert_eq!(kcf, 0, "no KCF payment before Standard Reward Mode");
    assert!(total <= 29_000_000_000u128 * 100_000_000);
    blue_score
}

/// A wide sibling layer (duplicate DAA scores) on top of a short chain, merged by one block.
async fn build_wide_dag(dag: &mut Dag, width: usize) -> Vec<Hash> {
    let genesis = dag.tc.params().genesis.hash;
    let base = dag.chain(genesis, 3).await;
    let mut layer = vec![];
    for _ in 0..width {
        layer.push(dag.add(vec![base]).await);
    }
    let merge = dag.add(layer.clone()).await;
    dag.chain(merge, 3).await;
    layer
}

#[tokio::test]
async fn reward_accounting_ordinal_rule_unique_slots_with_duplicate_daa_scores_and_reds() {
    let config = config(ORDINAL, 3);
    let mut dag = Dag::new(TestConsensus::new(&config));
    let workers = dag.tc.init();

    let layer = build_wide_dag(&mut dag, 8).await;

    // The layer really has duplicate DAA scores, and k = 3 really colors some of it red.
    let layer_scores: HashSet<u64> = layer.iter().map(|h| dag.headers[h].daa_score).collect();
    assert_eq!(layer_scores.len(), 1, "all 8 siblings share one DAA score");
    let reds = dag.red_count_on_chain();
    assert!(reds > 0, "k = 3 must color part of an 8-wide layer red");

    assert_ordinal_invariants(&dag);

    // Red miners receive nothing: reds own no slot and these DAGs carry no fees.
    let store = dag.tc.ghostdag_store();
    let (_, _, _, by_script) = virtual_issuance(&dag.tc);
    let red_blocks: Vec<Hash> = dag
        .selected_chain()
        .into_iter()
        .flat_map(|b| store.get_data(b).unwrap().mergeset_reds.iter().copied().collect::<Vec<_>>())
        .collect();
    assert_eq!(red_blocks.len(), reds);
    for red in red_blocks {
        let n = dag.numbers[&red];
        assert!(!by_script.contains_key(&miner(n).script_public_key), "red block {n} must not be paid");
    }

    dag.tc.shutdown(workers);
}

#[tokio::test]
async fn reward_accounting_daa_score_rule_double_pays_on_the_same_dag() {
    // Same DAG under the original #173 mapping: shows the defect the ordinal rule removes.
    let config = config(RewardSlotRule::DaaScore, 3);
    let mut dag = Dag::new(TestConsensus::new(&config));
    let workers = dag.tc.init();
    build_wide_dag(&mut dag, 8).await;

    // Every rewarded source (DAA blue or DAA red) claims slot = its DAA score.
    let store = dag.tc.ghostdag_store();
    let mut claims = BTreeMap::<u64, u64>::new();
    let mut expected_total = 0u128;
    for block in dag.selected_chain() {
        let data = store.get_data(block).unwrap();
        for source in data.mergeset_blues.iter().chain(data.mergeset_reds.iter()) {
            if *source == dag.tc.params().genesis.hash {
                continue; // genesis payload subsidy is not a schedule claim
            }
            let slot = dag.headers[source].daa_score;
            *claims.entry(slot).or_default() += 1;
            expected_total += subsidy_kazmi(slot) as u128;
        }
    }
    let duplicated = claims.values().filter(|count| **count > 1).count();
    assert!(duplicated > 0, "parallel blocks must claim the same DAA-score slot");
    assert_eq!(claims.values().max(), Some(&8), "the 8-wide layer pays one slot eight times");
    let (total, _, _, _) = virtual_issuance(&dag.tc);
    assert_eq!(total, expected_total, "the DAA-score rule pays every duplicate claim");

    dag.tc.shutdown(workers);
}

#[tokio::test]
async fn reward_accounting_ordinal_rule_survives_reorg_merge_and_restart() {
    let config = config(ORDINAL, 3);
    let directory = kaspa_database::utils::get_kaspa_tempdir();
    let open_db = || ConnBuilder::default().with_files_limit(10).with_db_path(directory.path().to_owned()).build().unwrap();
    let db = open_db();
    let (sender, _receiver) = async_channel::unbounded();
    let mut dag = Dag::new(TestConsensus::with_db(db.clone(), &config, sender));
    let workers = dag.tc.init();

    let genesis = dag.tc.params().genesis.hash;
    let fork = dag.chain(genesis, 2).await;
    let tip_a = dag.chain(fork, 6).await;
    assert_eq!(dag.tc.get_sink(), tip_a);
    let score_a = assert_ordinal_invariants(&dag);

    // A heavier competing branch reorganizes the virtual chain; A's coinbases leave the UTXO set.
    let tip_b = dag.chain(fork, 10).await;
    assert_eq!(dag.tc.get_sink(), tip_b, "the heavier branch must win");
    let score_b = assert_ordinal_invariants(&dag);
    assert!(score_b > score_a);
    let (_, _, _, by_script) = virtual_issuance(&dag.tc);
    for n in 3..=8 {
        assert!(!by_script.contains_key(&miner(n).script_public_key), "orphaned branch-A block {n} must not stay paid");
    }

    // Merge both branches: A's blocks are now blue or red, each paid at most once.
    let merged = dag.add(vec![tip_a, tip_b]).await;
    dag.chain(merged, 2).await;
    let before_restart = assert_ordinal_invariants(&dag);
    let issuance_before = virtual_issuance(&dag.tc).0;
    let sink = dag.tc.get_sink();

    dag.tc.shutdown(workers);
    let (headers, numbers) = (std::mem::take(&mut dag.headers), std::mem::take(&mut dag.numbers));
    drop(dag);
    drop(db);

    // Restart from disk: same sink, same issuance, invariants still hold, and the chain extends.
    let db = open_db();
    let (sender, _receiver) = async_channel::unbounded();
    let config = config.to_builder().skip_adding_genesis().build();
    let mut dag = Dag { tc: TestConsensus::with_db(db.clone(), &config, sender), next: 100, headers, numbers };
    let workers = dag.tc.init();
    assert_eq!(dag.tc.get_sink(), sink);
    assert_eq!(assert_ordinal_invariants(&dag), before_restart);
    assert_eq!(virtual_issuance(&dag.tc).0, issuance_before);
    dag.chain(sink, 3).await;
    assert_eq!(assert_ordinal_invariants(&dag), before_restart + 3);
    dag.tc.shutdown(workers);
}

/// Numbering on a real DAG: block count, DAA score, blue score, reward units and red blocks.
/// Reward units follow blue order, not block count or DAA score; the gap is exactly the reds.
#[tokio::test]
async fn reward_accounting_block_daa_blue_and_unit_numbering() {
    let config = config(ORDINAL, 3);
    let mut dag = Dag::new(TestConsensus::new(&config));
    let workers = dag.tc.init();

    // Three waves of 6 parallel blocks, each merged, then a short chain.
    let genesis = dag.tc.params().genesis.hash;
    let mut tip = dag.chain(genesis, 2).await;
    for _ in 0..3 {
        let mut wave = vec![];
        for _ in 0..6 {
            wave.push(dag.add(vec![tip]).await);
        }
        tip = dag.add(wave).await;
    }
    let sink = dag.chain(tip, 2).await;
    assert_eq!(dag.tc.get_sink(), sink);

    let blocks_in_past = dag.numbers.len() as u64; // every non-genesis block except the sink, plus genesis
    let blue_score = dag.sink_blue_score();
    let reds = dag.red_count_on_chain() as u64;
    let daa_score = dag.headers[&sink].daa_score;
    let chain_blocks = dag.selected_chain().len() as u64;
    let units_paid = dag.chain_slots().iter().filter(|s| s.unit > 0).count() as u64;
    eprintln!(
        "numbering: blocks_in_past={blocks_in_past} chain_blocks={chain_blocks} blue_score={blue_score} reds={reds} \
         daa_score={daa_score} units_paid={units_paid}"
    );

    // Every block in past(sink) (genesis included) is either a blue or a red of some chain block.
    assert_eq!(blocks_in_past, blue_score + reds);
    // Ordinal 0 (genesis/base) is unpaid; every other blue owns exactly one unit.
    assert_eq!(units_paid, blue_score - 1);
    // DAA score counts blues and reds alike (all inside the window here), so it runs ahead of the
    // reward unit by exactly the red count: R-1's "blocks 1 to 1,500" means units, not DAA scores.
    assert_eq!(daa_score, blocks_in_past - 1);
    assert_eq!(daa_score - (units_paid), reds);
    assert!(reds > 0 && chain_blocks < blue_score);
    assert_ordinal_invariants(&dag);
    dag.tc.shutdown(workers);
}

/// Consensus itself rejects coinbases that over-pay a blue or pay a red block's subsidy.
#[tokio::test]
async fn reward_accounting_consensus_rejects_overpaying_coinbases() {
    use kaspa_consensus_core::{blockstatus::BlockStatus, merkle::calc_hash_merkle_root, tx::TransactionOutput};

    let config = config(ORDINAL, 3);
    let mut dag = Dag::new(TestConsensus::new(&config));
    let workers = dag.tc.init();
    let genesis = dag.tc.params().genesis.hash;
    let base = dag.chain(genesis, 3).await;
    let mut layer = vec![];
    for _ in 0..8 {
        layer.push(dag.add(vec![base]).await);
    }
    let honest = dag.tc.build_utxo_valid_block_with_parents(Hash::from_u64_word(7_000_001), layer.clone(), miner(70), vec![]);
    let gd = dag.tc.ghostdag_manager().ghostdag(&layer);
    assert!(!gd.mergeset_reds.is_empty(), "the merging block must see reds");
    let red_miner = miner(dag.numbers[&gd.mergeset_reds[0]]).script_public_key;

    let tamper = |id: u64, edit: &dyn Fn(&mut Vec<TransactionOutput>)| {
        let mut block = honest.clone();
        edit(&mut block.transactions[0].outputs);
        block.header.hash_merkle_root = calc_hash_merkle_root(block.transactions.iter());
        block.header.hash = Hash::from_u64_word(id);
        block.to_immutable()
    };
    let overpay = tamper(7_000_002, &|outputs| outputs[0].value += 1);
    let pays_red = tamper(7_000_003, &|outputs| outputs.insert(1, TransactionOutput::new(subsidy_kazmi(4), red_miner.clone())));
    for bad in [overpay, pays_red] {
        let hash = bad.hash();
        let result = dag.tc.validate_and_insert_block(bad).virtual_state_task.await;
        assert!(
            !matches!(result, Ok(BlockStatus::StatusUTXOValid)),
            "a coinbase that mints more than the ordinal rule allows must not be UTXO-valid: {result:?}"
        );
        assert_ne!(dag.tc.get_sink(), hash);
    }
    let honest_hash = honest.header.hash;
    assert!(dag.tc.validate_and_insert_block(honest.to_immutable()).virtual_state_task.await.is_ok());
    dag.chain(honest_hash, 2).await;
    assert_ordinal_invariants(&dag);
    dag.tc.shutdown(workers);
}
