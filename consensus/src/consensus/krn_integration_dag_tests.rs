//! Real-GHOSTDAG integration tests of the experimental KRN model with the gated ordinal
//! coinbase (M-7 ordinal rule, settling-block KRN draw).
//!
//! # ISOLATED, TEST-ONLY, NOT ACTIVATED
//!
//! Every test runs on a test-only copy of Simnet with the finite-emission gate configured. No
//! shipped network parameters change and no shipped build can attach a KRN provider. KRN
//! events are carried by blocks as test metadata (stand-ins for the transactions that would
//! carry them; the transaction format R1 is undecided). The KRN durations are shrunk so the
//! state machine runs within the first ~1,550 blocks; the lottery seed is the placeholder
//! (K-7 / E1 undecided).
//!
//! Acceptance semantics used here, mirroring Kaspa transaction acceptance: a chain block `C`
//! accepts the KRN events carried by every block of its mergeset (blues and reds). The KRN
//! state after `C` is the state after its selected parent, advanced to `C`'s DAA score and past
//! median time, with those events applied in canonical order. `C`'s coinbase draws from its
//! selected parent's state, so nothing a block accepts influences its own draw.

use super::test_consensus::TestConsensus;
use crate::{
    model::stores::ghostdag::GhostdagStoreReader,
    processes::{
        emission_candidate::cumulative_kazmi,
        incremental_issuance_state::{ISSUANCE_STATE_FIELD_SIZE, IncrementalIssuanceState, parse_state_field},
        krn::{self, Clock, KrnEvent, KrnParams, KrnRewardState, Outpoint},
        krn_integration::{self, ChainKrnState, KrnChainStates, placeholder_seed},
        reward_accounting::{BlueRewardSlot, mergeset_blue_slots},
        window::WindowManager,
    },
};
use kaspa_consensus_core::{
    BlockHashSet,
    api::ConsensusApi,
    block::Block,
    blockstatus::BlockStatus,
    coinbase::MinerData,
    config::{
        Config, ConfigBuilder,
        params::{FiniteEmissionParams, RewardSlotRule, SIMNET_PARAMS},
    },
    merkle::calc_hash_merkle_root,
    tx::{ScriptPublicKey, ScriptVec, Transaction},
};
use kaspa_hashes::Hash;
use std::{
    collections::HashMap,
    sync::{Arc, RwLock},
};

const K: u16 = 10;
const BOOTSTRAP_UNITS: u64 = 1_500;

fn script(byte: u8) -> ScriptPublicKey {
    ScriptPublicKey::new(0, ScriptVec::from_slice(&[byte; 34]))
}

fn miner(n: u64) -> MinerData {
    let mut bytes = vec![0x51u8; 34];
    bytes[..8].copy_from_slice(&n.to_le_bytes());
    MinerData::new(ScriptPublicKey::new(0, ScriptVec::from_slice(&bytes)), vec![])
}

/// Shrunk durations (DAA scores): activation 5, qualification 10; grace in PMT is one hour,
/// far above the gap between test blocks, so only explicit unbonding ends eligibility.
fn krn_params() -> KrnParams {
    KrnParams {
        activation: 5,
        qualification: 10,
        verification_interval: 1,
        grace: 3,
        grace_pmt_ms: 3_600_000,
        abandonment: 50,
        unbonding: 20,
    }
}

/// Uniform-looking test block hash, so test blocks resemble real block hashes.
fn block_hash(n: u64) -> Hash {
    fn splitmix(mut z: u64) -> u64 {
        z = z.wrapping_add(0x9e37_79b9_7f4a_7c15);
        z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        z ^ (z >> 31)
    }
    let seed = 0xd7_0000_0000 + n * 4;
    Hash::from_le_u64([splitmix(seed), splitmix(seed + 1), splitmix(seed + 2), splitmix(seed + 3)])
}

/// A test KRN `n`: outpoint, service key and a distinct 34-byte reward script.
struct TestKrn(u8);

impl TestKrn {
    fn outpoint(&self) -> Outpoint {
        Outpoint { transaction_id: [self.0; 32], index: 0 }
    }
    fn id(&self) -> krn::KrnId {
        krn::krn_id(&self.outpoint())
    }
    fn reward_script_bytes(&self) -> Vec<u8> {
        vec![0xa0 ^ self.0; 34]
    }
    fn reward_script(&self) -> ScriptPublicKey {
        ScriptPublicKey::new(krn_integration::KRN_REWARD_SCRIPT_VERSION, ScriptVec::from_slice(&self.reward_script_bytes()))
    }
    fn register(&self) -> KrnEvent {
        KrnEvent::Register {
            outpoint: self.outpoint(),
            collateral: krn::KRN_COLLATERAL_KAZMI,
            service_key: [self.0; 32],
            reward_script: self.reward_script_bytes(),
        }
    }
    fn heartbeat(&self) -> KrnEvent {
        KrnEvent::Heartbeat { id: self.id(), service_key: [self.0; 32] }
    }
    fn unbond(&self) -> KrnEvent {
        KrnEvent::Unbond { id: self.id() }
    }
}

/// Everything the test recorded about one inserted block.
struct BlockRecord {
    daa_score: u64,
    coinbase: Transaction,
    slots: Vec<BlueRewardSlot>,
    settled_unit: u64,
    reward: KrnRewardState,
    /// The model's view of the parent state the draw used (for winner checks).
    parent_eligible: Vec<(krn::KrnId, Vec<u8>)>,
}

struct KrnDag {
    tc: TestConsensus,
    developer: ScriptPublicKey,
    community: ScriptPublicKey,
    states: Arc<RwLock<KrnChainStates>>,
    carried: HashMap<Hash, Vec<KrnEvent>>,
    records: HashMap<Hash, BlockRecord>,
    next: u64,
}

impl KrnDag {
    /// `tag` keeps the developer destination unique per test, which keys the provider.
    fn new(tag: u8) -> Self {
        Self::new_with(tag, |builder| builder)
    }

    /// As [`Self::new`], with extra node configuration (for example the H-2 V2 rule).
    fn new_with(tag: u8, configure: impl FnOnce(ConfigBuilder) -> ConfigBuilder) -> Self {
        let developer = script(tag);
        let community = script(tag ^ 0x0f);
        let states = Arc::new(RwLock::new(KrnChainStates::default()));
        krn_integration::register_provider(developer.clone(), krn_integration::provider(states.clone()));
        let config: Config = configure(ConfigBuilder::new(SIMNET_PARAMS.clone()).edit_consensus_params(|params| {
            params.blockrate.ghostdag_k = K;
            params.finite_emission = FiniteEmissionParams {
                activation_daa_score: Some(0),
                developer_destination: Some(developer.clone()),
                community_destination: Some(community.clone()),
                slot_rule: RewardSlotRule::MergesetBlueOrdinal { base_blue_score: 0 },
            };
        }))
        .build();
        let tc = TestConsensus::new(&config);
        let genesis = tc.params().genesis.hash;
        states.write().unwrap().insert(genesis, ChainKrnState::initial(krn_params()));
        Self { tc, developer, community, states, carried: HashMap::new(), records: HashMap::new(), next: 1 }
    }

    async fn add(&mut self, parents: Vec<Hash>, events: Vec<KrnEvent>) -> Hash {
        let n = self.next;
        self.next += 1;
        let hash = block_hash(n);
        let block: Block = self.tc.build_utxo_valid_block_with_parents(hash, parents, miner(n), vec![]).to_immutable();
        let daa_score = block.header.daa_score;
        let coinbase = block.transactions[0].clone();
        self.tc.validate_and_insert_block(block).virtual_state_task.await.expect("block must be valid");

        let gd = self.tc.ghostdag_store().get_data(hash).unwrap();
        let pmt_ms = self.tc.window_manager().calc_past_median_time_for_known_hash(hash).unwrap();
        let slots = mergeset_blue_slots(0, &gd, &BlockHashSet::default()).unwrap();
        let settled_unit = slots.iter().map(|s| s.unit).max().unwrap_or(0);
        let accepted: Vec<KrnEvent> = gd
            .mergeset_blues
            .iter()
            .chain(gd.mergeset_reds.iter())
            .flat_map(|b| self.carried.get(b).cloned().unwrap_or_default())
            .collect();
        let sp = gd.selected_parent;
        let parent = self.states.read().unwrap().get(&sp).expect("selected parent state").clone();
        let parent_eligible = parent.registry.eligible_set();
        let (reward, state, _results) = parent
            .child(settled_unit, &placeholder_seed(&sp), Clock { daa: daa_score, pmt_ms }, &accepted)
            .expect("model accepts block");
        self.states.write().unwrap().insert(hash, state);
        self.carried.insert(hash, events);
        self.records.insert(hash, BlockRecord { daa_score, coinbase, slots, settled_unit, reward, parent_eligible });
        hash
    }

    /// Extend `tip` by `length` single-parent blocks, each carrying `events()`.
    async fn chain(&mut self, mut tip: Hash, length: usize, events: impl Fn() -> Vec<KrnEvent>) -> Hash {
        for _ in 0..length {
            tip = self.add(vec![tip], events()).await;
        }
        tip
    }

    fn state(&self, block: Hash) -> ChainKrnState {
        self.states.read().unwrap().get(&block).unwrap().clone()
    }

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

    /// Outputs of `block`'s coinbase paying `spk`.
    fn paid_to(&self, block: Hash, spk: &ScriptPublicKey) -> Vec<u64> {
        self.records[&block].coinbase.outputs.iter().filter(|o| &o.script_public_key == spk).map(|o| o.value).collect()
    }

    /// Per-block checks against the model: output bound, the single KRN output and its winner,
    /// developer and KRN/KCF amounts from independent arithmetic (10 % / 2 % / 8 %, floored).
    fn check_block(&self, block: Hash, krns: &[&TestKrn]) {
        let r = &self.records[&block];
        assert!(r.coinbase.outputs.len() <= K as usize + 4, "coinbase output bound k + 4");
        let krn_outputs: Vec<(Vec<u64>, &TestKrn)> =
            krns.iter().map(|k| (self.paid_to(block, &k.reward_script()), *k)).filter(|(v, _)| !v.is_empty()).collect();
        assert!(krn_outputs.len() <= 1 && krn_outputs.iter().all(|(v, _)| v.len() == 1), "at most one KRN output per coinbase");

        let standard: Vec<&BlueRewardSlot> = r.slots.iter().filter(|s| s.unit > BOOTSTRAP_UNITS).collect();
        let standard_mode = !standard.is_empty() && r.reward != KrnRewardState::NoneRegistered;
        let mut dev = 0u64;
        let mut eight = 0u64;
        for s in &r.slots {
            if s.unit > BOOTSTRAP_UNITS && standard_mode {
                dev += s.subsidy * 2 / 100;
                eight += s.subsidy * 8 / 100;
            } else {
                dev += s.subsidy / 10;
            }
        }
        assert_eq!(self.paid_to(block, &self.developer).iter().sum::<u64>(), dev, "developer share");
        match &r.reward {
            KrnRewardState::Eligible(winner) => {
                assert!(standard_mode && r.settled_unit > BOOTSTRAP_UNITS);
                // Winner = eligible[select_index(seed, n)] over the selected parent's registry.
                let seed = placeholder_seed(&self.tc.ghostdag_store().get_selected_parent(block).unwrap());
                let index = krn::select_index(&seed, r.parent_eligible.len() as u64) as usize;
                assert_eq!(winner, &r.parent_eligible[index].1);
                assert_eq!(krn_outputs.len(), 1);
                assert_eq!(krn_outputs[0].1.reward_script_bytes(), *winner);
                assert_eq!(krn_outputs[0].0[0], eight, "KRN receives floor(8 %) of every standard unit settled");
                assert!(self.paid_to(block, &self.community).is_empty());
            }
            KrnRewardState::AllOffline => {
                assert!(krn_outputs.is_empty());
                assert_eq!(self.paid_to(block, &self.community).iter().sum::<u64>(), eight, "KCF receives the 8 %");
            }
            KrnRewardState::NoneRegistered => {
                assert!(krn_outputs.is_empty() && self.paid_to(block, &self.community).is_empty());
                assert_eq!(eight, 0);
            }
        }
    }

    /// Exact conservation on the current selected chain, per destination.
    fn check_chain_conservation(&self, krns: &[&TestKrn]) -> (u128, u128, u128) {
        let chain = self.selected_chain();
        let sink_blue_score = self.tc.ghostdag_store().get_blue_score(self.tc.get_sink()).unwrap();
        let (mut dev, mut kcf) = (0u128, 0u128);
        let mut krn_paid: HashMap<Vec<u8>, u128> = HashMap::new();
        for block in &chain {
            let r = &self.records[block];
            let standard_mode = r.reward != KrnRewardState::NoneRegistered;
            for s in &r.slots {
                if s.unit > BOOTSTRAP_UNITS && standard_mode {
                    dev += (s.subsidy * 2 / 100) as u128;
                    let eight = (s.subsidy * 8 / 100) as u128;
                    match &r.reward {
                        KrnRewardState::Eligible(w) => *krn_paid.entry(w.clone()).or_default() += eight,
                        KrnRewardState::AllOffline => kcf += eight,
                        KrnRewardState::NoneRegistered => unreachable!(),
                    }
                } else {
                    dev += (s.subsidy / 10) as u128;
                }
            }
        }
        let utxos = self.tc.get_virtual_utxos(None, usize::MAX, false);
        let mut by_script = HashMap::<ScriptPublicKey, u128>::new();
        for (_, entry) in utxos {
            *by_script.entry(entry.script_public_key.clone()).or_default() += entry.amount as u128;
        }
        let total: u128 = by_script.values().sum();
        assert_eq!(total, cumulative_kazmi(sink_blue_score - 1) as u128, "issuance equals the schedule prefix exactly");
        assert_eq!(by_script.get(&self.developer).copied().unwrap_or(0), dev);
        assert_eq!(by_script.get(&self.community).copied().unwrap_or(0), kcf);
        let mut krn_total = 0u128;
        for k in krns {
            let expected = krn_paid.get(&k.reward_script_bytes()).copied().unwrap_or(0);
            assert_eq!(by_script.get(&k.reward_script()).copied().unwrap_or(0), expected, "KRN {} paid", k.0);
            krn_total += expected;
        }
        (dev, krn_total, kcf)
    }
}

#[tokio::test]
async fn krn_integration_real_dag_bootstrap_boundary_lottery_offline_and_reorg() {
    let mut dag = KrnDag::new(0xd7);
    let workers = dag.tc.init();
    let (a, b) = (TestKrn(1), TestKrn(2));
    let krns = [&a, &b];
    let genesis = dag.tc.params().genesis.hash;
    let both_heartbeats = || vec![TestKrn(1).heartbeat(), TestKrn(2).heartbeat()];

    // Block 2 carries both registrations; every later block carries both heartbeats
    // (rejected while activating, then streaks, then qualified around DAA ~20).
    let b1 = dag.add(vec![genesis], vec![]).await;
    let b2 = dag.add(vec![b1], vec![a.register(), b.register()]).await;
    let tip = dag.chain(b2, 1_493, both_heartbeats).await; // blue score 1,495
    assert_eq!(dag.tc.ghostdag_store().get_blue_score(tip).unwrap(), 1_495);
    assert_eq!(dag.state(tip).registry.eligible_set().len(), 2, "both KRNs qualified long before unit 1,500");

    // Timing on the real chain (owner clarification 2026-12-11: activation and uptime run
    // concurrently). The registrations are accepted by block 3, the first heartbeats by block 4,
    // so with activation 5 and uptime 10 both KRNs qualify exactly 10 DAA after the first
    // accepted heartbeat, not after activation + uptime.
    let chain = dag.selected_chain();
    let daa_of = |i: usize| dag.records[&chain[i]].daa_score;
    let first_heartbeat = chain.iter().position(|h| dag.state(*h).registry.records().any(|r| r.last_heartbeat.is_some())).unwrap();
    assert_eq!(first_heartbeat, 3, "block 4 accepts the first heartbeats");
    let qualified_at = daa_of(first_heartbeat) + krn_params().qualification;
    for h in &chain[..40] {
        let eligible = dag.state(*h).registry.eligible_set().len();
        let daa = dag.records[h].daa_score;
        assert_eq!(eligible, if daa >= qualified_at { 2 } else { 0 }, "eligibility at DAA {daa}");
    }

    // Bootstrap: units 1..=1,494 settled so far pay 90/10 only and never latch Standard Mode.
    for block in dag.selected_chain() {
        dag.check_block(block, &krns);
        assert_eq!(dag.records[&block].reward, KrnRewardState::NoneRegistered);
        assert!(!dag.state(block).standard_mode_entered, "no latch during Bootstrap (K-2)");
    }

    // A wide layer of 10 blues merged by one block settles units 1,496..=1,505: five Bootstrap
    // and five Standard units, one KRN draw at unit 1,505.
    let mut layer = vec![];
    for _ in 0..10 {
        layer.push(dag.add(vec![tip], both_heartbeats()).await);
    }
    let merge = dag.add(layer.clone(), both_heartbeats()).await;
    let units: Vec<u64> = dag.records[&merge].slots.iter().map(|s| s.unit).collect();
    assert_eq!(units, (1_496..=1_505).collect::<Vec<_>>());
    assert!(matches!(dag.records[&merge].reward, KrnRewardState::Eligible(_)));
    dag.check_block(merge, &krns);
    assert!(dag.state(merge).standard_mode_entered, "the first Standard draw latches the flag");
    for sibling in &layer {
        dag.check_block(*sibling, &krns); // non-chain coinbases are still consensus-valid
    }

    // Standard Mode with two eligible KRNs: one draw per settling block, both KRNs win.
    let standard_tip = dag.chain(merge, 60, both_heartbeats).await;
    let mut winners = std::collections::HashSet::new();
    for block in dag.selected_chain().into_iter().rev().take(60) {
        dag.check_block(block, &krns);
        if let KrnRewardState::Eligible(w) = &dag.records[&block].reward {
            winners.insert(w.clone());
        }
    }
    assert_eq!(winners.len(), 2, "both eligible KRNs are drawn over 60 settling blocks");
    dag.check_chain_conservation(&krns);

    // Branch X: both KRNs unbond. After acceptance no KRN is eligible and the latched flag
    // sends the 8 % to the KASCADE Community Fund.
    let unbond = dag.add(vec![standard_tip], vec![a.unbond(), b.unbond()]).await;
    let x_tip = dag.chain(unbond, 10, Vec::new).await;
    assert!(dag.state(x_tip).registry.eligible_set().is_empty());
    let offline: Vec<Hash> =
        dag.selected_chain().into_iter().rev().take(9).filter(|h| dag.records[h].reward == KrnRewardState::AllOffline).collect();
    assert_eq!(offline.len(), 9, "every block after the unbond is accepted draws AllOffline");
    for block in &offline {
        dag.check_block(*block, &krns);
    }
    let (_, _, kcf_x) = dag.check_chain_conservation(&krns);
    assert!(kcf_x > 0);

    // Branch Y from the same fork point keeps heartbeating and outgrows X: the virtual chain
    // reorganizes, the registry follows Y and the KCF payments of X leave the UTXO set.
    let y_tip = dag.chain(standard_tip, 14, both_heartbeats).await;
    assert_eq!(dag.tc.get_sink(), y_tip, "branch Y is the new selected chain");
    assert_eq!(dag.state(y_tip).registry.eligible_set().len(), 2);
    for block in dag.selected_chain().into_iter().rev().take(14) {
        dag.check_block(block, &krns);
        assert!(matches!(dag.records[&block].reward, KrnRewardState::Eligible(_)));
    }
    let (_, krn_y, kcf_y) = dag.check_chain_conservation(&krns);
    assert_eq!(kcf_y, 0, "branch X's community payments were reorganized out");
    assert!(krn_y > 0);
    assert!(dag.records.contains_key(&x_tip));

    // Consensus enforces the winner: the same block with its KRN output redirected to the
    // other KRN is never accepted onto the selected chain.
    let mut forged = dag.tc.build_utxo_valid_block_with_parents(block_hash(9_999_999), vec![y_tip], miner(9_999_999), vec![]);
    let winner = match &dag.state(y_tip).draw(u64::MAX, &placeholder_seed(&y_tip)).unwrap().0 {
        KrnRewardState::Eligible(w) => w.clone(),
        other => panic!("expected an eligible winner, got {other:?}"),
    };
    let (winner_krn, loser_krn) = if winner == a.reward_script_bytes() { (&a, &b) } else { (&b, &a) };
    let coinbase = &mut forged.transactions[0];
    let output = coinbase.outputs.iter_mut().find(|o| o.script_public_key == winner_krn.reward_script()).expect("winner output");
    output.script_public_key = loser_krn.reward_script();
    coinbase.finalize();
    forged.header.hash_merkle_root = calc_hash_merkle_root(forged.transactions.iter());
    let forged = forged.to_immutable();
    let forged_hash = forged.hash();
    let result = dag.tc.validate_and_insert_block(forged).virtual_state_task.await;
    if result.is_ok() {
        assert_eq!(dag.tc.block_status(forged_hash), BlockStatus::StatusDisqualifiedFromChain, "a forged KRN payout is disqualified");
    }
    assert_eq!(dag.tc.get_sink(), y_tip, "the forged block never becomes the sink");

    dag.tc.shutdown(workers);
}

/// H-2 V2 compatibility (owner decision H-2 V2, 2026-12-10, with the KRN decisions of
/// 2026-12-11): with the mandatory incremental issuance-state rule on, every chain block of a
/// gated ordinal chain that pays developer, KRN and community shares carries and passes the
/// V2 commitment, and the authenticated state mints exactly the 29B schedule prefix, defers
/// nothing and pays everything it mints, across the Bootstrap boundary, a wide merge, a
/// KCF branch and a reorg.
#[tokio::test]
async fn krn_integration_h2_v2_issuance_state_matches_ordinal_krn_rewards() {
    let mut dag = KrnDag::new_with(0xd9, |builder| builder.enable_simnet_issuance_v2_rule());
    let workers = dag.tc.init();
    assert!(dag.tc.simnet_issuance_v2_active(), "the H-2 V2 rule is active on this Simnet copy");
    let (a, b) = (TestKrn(1), TestKrn(2));
    let krns = [&a, &b];
    let genesis = dag.tc.params().genesis.hash;
    let both_heartbeats = || vec![TestKrn(1).heartbeat(), TestKrn(2).heartbeat()];

    let b1 = dag.add(vec![genesis], vec![]).await;
    let b2 = dag.add(vec![b1], vec![a.register(), b.register()]).await;
    let tip = dag.chain(b2, 1_493, both_heartbeats).await;
    let mut layer = vec![];
    for _ in 0..10 {
        layer.push(dag.add(vec![tip], both_heartbeats()).await);
    }
    let merge = dag.add(layer, both_heartbeats()).await;
    let standard_tip = dag.chain(merge, 30, both_heartbeats).await;
    check_issuance_states(&dag, &krns, "standard");

    let unbond = dag.add(vec![standard_tip], vec![a.unbond(), b.unbond()]).await;
    let x_tip = dag.chain(unbond, 10, Vec::new).await;
    assert_eq!(dag.tc.get_sink(), x_tip);
    assert!(dag.records[&x_tip].reward == KrnRewardState::AllOffline);
    let (_, _, kcf_x) = check_issuance_states(&dag, &krns, "branch X (KCF)");
    assert!(kcf_x > 0);

    let y_tip = dag.chain(standard_tip, 14, both_heartbeats).await;
    assert_eq!(dag.tc.get_sink(), y_tip, "branch Y is the new selected chain");
    let (_, krn_y, kcf_y) = check_issuance_states(&dag, &krns, "branch Y after reorg");
    assert_eq!(kcf_y, 0);
    assert!(krn_y > 0);

    dag.tc.shutdown(workers);
}

/// Every chain block: UTXO-valid, its coinbase opens with the selected parent's V2 commitment,
/// and its own authenticated state equals the schedule prefix it settles, fully paid. Also
/// checks the KRN rules per block and exact per-destination conservation.
fn check_issuance_states(dag: &KrnDag, krns: &[&TestKrn], label: &str) -> (u128, u128, u128) {
    let store = dag.tc.ghostdag_store();
    for block in dag.selected_chain() {
        assert_eq!(dag.tc.block_status(block), BlockStatus::StatusUTXOValid, "{label}: chain block valid");
        dag.check_block(block, krns);
        let state: IncrementalIssuanceState =
            bincode::deserialize(&dag.tc.get_simnet_issuance_v2_state(block).expect("V2 state for every chain block")).unwrap();
        let parent = store.get_selected_parent(block).unwrap();
        let blue_score = store.get_blue_score(block).unwrap();
        let settled = dag.records[&block].settled_unit;
        assert_eq!(settled, blue_score - 1, "{label}: a chain block settles every unit below its blue score");
        assert_eq!(state.tip, block);
        assert_eq!(state.minted, cumulative_kazmi(settled), "{label}: authenticated minted = 29B schedule prefix");
        assert_eq!(state.paid, state.minted, "{label}: every minted unit is paid (dev, KRN, KCF and miners)");
        assert_eq!(state.deferred, 0, "{label}: the finite path defers nothing");
        let payload = &dag.records[&block].coinbase.payload;
        let parent_state: Option<IncrementalIssuanceState> =
            dag.tc.get_simnet_issuance_v2_state(parent).map(|bytes| bincode::deserialize(&bytes).unwrap());
        if let Some(parent_state) = parent_state {
            let field = payload
                .windows(ISSUANCE_STATE_FIELD_SIZE)
                .any(|w| parse_state_field(w).is_ok_and(|digest| digest == parent_state.commitment()));
            assert!(field, "{label}: coinbase carries the selected parent's V2 commitment");
        }
    }
    dag.check_chain_conservation(krns)
}
