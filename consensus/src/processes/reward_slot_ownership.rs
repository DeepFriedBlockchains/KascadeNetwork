//! Reward-slot ownership model (Phase 6, owner decision M-7, 2026-12-10).
//!
//! PURE, STD-ONLY, UNWIRED REFERENCE MODEL. This file is not registered in `processes/mod.rs`
//! and is not consulted by `CoinbaseManager`. It changes no consensus behavior. The slot rule
//! below is a proposal and is **PENDING OWNER APPROVAL**. The emission curve (M-5) is not
//! chosen here: the schedule is an injected `subsidy(slot)` function and the model only
//! proves that whatever schedule is approved is paid at most once per slot.
//!
//! # Problem
//!
//! `finite_emission::reward_slot` maps a block to `daa_score - activation_daa_score`. DAA scores
//! are not unique: parallel blocks share a score, and merges make the chain's score jump. Two
//! parallel blocks can therefore both claim slot `s`, so issuance is not bounded by the schedule
//! total (see `m7_daa_score_mapping_double_pays_counterexample`).
//!
//! # Proposed rule (mergeset-blue ordinal)
//!
//! Each selected-chain block `C` with selected parent `P` pays the blue blocks of its mergeset
//! (the selected parent first, then the remaining blues in canonical GHOSTDAG mergeset order).
//! The `i`-th paid blue of `C` owns slot `counter(P) + i`, and
//! `counter(C) = counter(P) + |mergeset_blues(C)|`. Red blocks own no slot (fees only).
//!
//! `counter` is the blue score measured from the activation base, so it is already committed in
//! every header and validated by GHOSTDAG. Along any selected chain the mergesets partition the
//! chain's past, so:
//!
//! 1. every blue block on that chain's past owns exactly one slot and no slot has two owners;
//! 2. the owned slots are exactly the contiguous prefix `0..counter(tip)`;
//! 3. issuance along that chain is `sum(subsidy(s) for s < counter(tip))`, which is at most the
//!    schedule total for any schedule, whatever the DAG shape, competing tips or reorg history;
//! 4. the per-chain-block state `(counter, issued)` is a pure function of the selected parent's
//!    state and the block's mergeset, so pruning (resume from a stored state at the pruning
//!    point), restart (16-byte round trip) and replay (idempotent re-application) give the same
//!    result as a full replay from the activation base.
//!
//! # Alternatives considered
//!
//! * One slot per selected-chain block (`counter(C) = counter(P) + 1`). Also unique and simple,
//!   but issuance per second then tracks the chain-block rate rather than the block rate, which
//!   changes the emission timeline at 5 BPS. Rejected as a silent schedule change.
//! * DAA-score slots with a "first claimant wins" registry. Requires extra consensus state and
//!   order-dependent tie breaking; reorg handling is harder to prove. Rejected.
//! * Per-block `daa_score` slots with red blocks excluded. Still double-pays parallel blues.
//!
//! # Open items (not decided here)
//!
//! * Whether the activation base itself owns slot 0 (this model lets it, as an ordinary blue).
//! * Mapping from blue-score ordinal to wall-clock timeline at 5 BPS (interacts with M-5).
//! * Consensus wiring: coinbase validation must check `counter(C) == blue_score(C) - base` and
//!   pay exactly the computed per-blue subsidies; storage of `(counter, issued)` alongside the
//!   pruning-point issuance carrier (#175).

use std::collections::{BTreeSet, HashMap, HashSet};

pub type BlockId = u64;

/// Errors from the ownership model. Every arithmetic step is checked.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum OwnershipError {
    UnknownBlock(BlockId),
    MissingParentState(BlockId),
    CounterOverflow,
    IssuanceOverflow,
    CommitmentMismatch { expected: u64, computed: u64 },
    BadEncoding,
}

/// Per-chain-block issuance state. `counter` = slots assigned so far on this chain;
/// `issued` = Kazmi issued for those slots.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ChainIssuanceState {
    pub counter: u64,
    pub issued: u64,
}

impl ChainIssuanceState {
    /// Apply one chain block that pays `paid_blues` blue blocks.
    pub fn advance(self, paid_blues: u64, subsidy: &dyn Fn(u64) -> u64) -> Result<Self, OwnershipError> {
        let mut issued = self.issued;
        for i in 0..paid_blues {
            let slot = self.counter.checked_add(i).ok_or(OwnershipError::CounterOverflow)?;
            issued = issued.checked_add(subsidy(slot)).ok_or(OwnershipError::IssuanceOverflow)?;
        }
        let counter = self.counter.checked_add(paid_blues).ok_or(OwnershipError::CounterOverflow)?;
        Ok(Self { counter, issued })
    }

    /// Fixed 16-byte little-endian encoding (restart / pruning-point storage).
    pub fn to_bytes(self) -> [u8; 16] {
        let mut out = [0u8; 16];
        out[..8].copy_from_slice(&self.counter.to_le_bytes());
        out[8..].copy_from_slice(&self.issued.to_le_bytes());
        out
    }

    pub fn from_bytes(bytes: &[u8]) -> Result<Self, OwnershipError> {
        if bytes.len() != 16 {
            return Err(OwnershipError::BadEncoding);
        }
        let counter = u64::from_le_bytes(bytes[..8].try_into().map_err(|_| OwnershipError::BadEncoding)?);
        let issued = u64::from_le_bytes(bytes[8..].try_into().map_err(|_| OwnershipError::BadEncoding)?);
        Ok(Self { counter, issued })
    }
}

/// Model block: GHOSTDAG-lite data sufficient for the ownership proof.
#[derive(Clone, Debug)]
pub struct ModelBlock {
    pub parents: Vec<BlockId>,
    pub selected_parent: Option<BlockId>,
    pub blue_score: u64,
    /// Selected parent first, then the remaining blues in canonical order.
    pub mergeset_blues: Vec<BlockId>,
    pub mergeset_reds: Vec<BlockId>,
    past: HashSet<BlockId>,
}

/// Model DAG. Block 0 is the activation base. The coloring is a simplified k-cluster rule; the
/// ownership invariants depend only on mergesets partitioning each chain's past, not on the
/// exact coloring.
pub struct ModelDag {
    pub k: usize,
    pub blocks: Vec<ModelBlock>,
}

impl ModelDag {
    pub fn new(k: usize) -> Self {
        let base = ModelBlock {
            parents: vec![],
            selected_parent: None,
            blue_score: 0,
            mergeset_blues: vec![],
            mergeset_reds: vec![],
            past: HashSet::new(),
        };
        Self { k, blocks: vec![base] }
    }

    pub fn block(&self, id: BlockId) -> Result<&ModelBlock, OwnershipError> {
        self.blocks.get(id as usize).ok_or(OwnershipError::UnknownBlock(id))
    }

    fn in_past(&self, ancestor: BlockId, of: BlockId) -> bool {
        self.blocks[of as usize].past.contains(&ancestor)
    }

    fn anticone(&self, a: BlockId, b: BlockId) -> bool {
        a != b && !self.in_past(a, b) && !self.in_past(b, a)
    }

    /// Add a block with the given (deduplicated, existing) parents. Returns its id.
    pub fn add_block(&mut self, parents: &[BlockId]) -> Result<BlockId, OwnershipError> {
        let parents: Vec<BlockId> = parents.iter().copied().collect::<BTreeSet<_>>().into_iter().collect();
        assert!(!parents.is_empty(), "only the activation base has no parents");
        for &p in &parents {
            self.block(p)?;
        }
        let mut past = HashSet::new();
        for &p in &parents {
            past.insert(p);
            past.extend(self.blocks[p as usize].past.iter().copied());
        }
        let sp = *parents.iter().max_by_key(|&&p| (self.blocks[p as usize].blue_score, p)).expect("non-empty");
        let sp_past = &self.blocks[sp as usize].past;
        let mut rest: Vec<BlockId> = past.iter().copied().filter(|&b| b != sp && !sp_past.contains(&b)).collect();
        rest.sort_by_key(|&b| (self.blocks[b as usize].blue_score, b));
        let mut blues = vec![sp];
        let mut reds = vec![];
        for b in rest {
            let anticone_blues = blues.iter().filter(|&&x| self.anticone(x, b)).count();
            if anticone_blues <= self.k && blues.len() <= self.k {
                blues.push(b);
            } else {
                reds.push(b);
            }
        }
        let blue_score = self.blocks[sp as usize].blue_score + blues.len() as u64;
        let id = self.blocks.len() as BlockId;
        self.blocks.push(ModelBlock {
            parents,
            selected_parent: Some(sp),
            blue_score,
            mergeset_blues: blues,
            mergeset_reds: reds,
            past,
        });
        Ok(id)
    }

    /// Selected chain from the activation base to `tip`, inclusive.
    pub fn selected_chain(&self, tip: BlockId) -> Result<Vec<BlockId>, OwnershipError> {
        let mut chain = vec![tip];
        let mut cur = self.block(tip)?;
        while let Some(sp) = cur.selected_parent {
            chain.push(sp);
            cur = self.block(sp)?;
        }
        chain.reverse();
        Ok(chain)
    }

    /// Slot owners along the selected chain ending at `tip`: `owners[slot] = block`.
    pub fn slot_owners(&self, tip: BlockId) -> Result<Vec<BlockId>, OwnershipError> {
        let mut owners = vec![];
        for c in self.selected_chain(tip)? {
            owners.extend(self.blocks[c as usize].mergeset_blues.iter().copied());
        }
        Ok(owners)
    }
}

/// Full-replay state of the chain ending at `tip`, with the header commitment checked at
/// every chain block (`counter == blue_score - blue_score(base)`).
pub fn replay_chain(dag: &ModelDag, tip: BlockId, subsidy: &dyn Fn(u64) -> u64) -> Result<ChainIssuanceState, OwnershipError> {
    let chain = dag.selected_chain(tip)?;
    resume_chain(dag, ChainIssuanceState::default(), &chain[1..], subsidy)
}

/// Resume from a stored state (e.g. at a pruning point) over the chain blocks above it.
pub fn resume_chain(
    dag: &ModelDag,
    mut state: ChainIssuanceState,
    chain_above: &[BlockId],
    subsidy: &dyn Fn(u64) -> u64,
) -> Result<ChainIssuanceState, OwnershipError> {
    for &c in chain_above {
        let b = dag.block(c)?;
        state = state.advance(b.mergeset_blues.len() as u64, subsidy)?;
        if state.counter != b.blue_score {
            return Err(OwnershipError::CommitmentMismatch { expected: b.blue_score, computed: state.counter });
        }
    }
    Ok(state)
}

/// Per-block ledger keyed by block id. Applying a block requires its selected parent's state;
/// re-applying a block is idempotent.
#[derive(Default)]
pub struct IssuanceLedger {
    states: HashMap<BlockId, ChainIssuanceState>,
}

impl IssuanceLedger {
    pub fn apply(&mut self, dag: &ModelDag, id: BlockId, subsidy: &dyn Fn(u64) -> u64) -> Result<ChainIssuanceState, OwnershipError> {
        if let Some(s) = self.states.get(&id) {
            return Ok(*s);
        }
        let b = dag.block(id)?;
        let state = match b.selected_parent {
            None => ChainIssuanceState::default(),
            Some(sp) => {
                let parent = *self.states.get(&sp).ok_or(OwnershipError::MissingParentState(sp))?;
                let s = parent.advance(b.mergeset_blues.len() as u64, subsidy)?;
                if s.counter != b.blue_score {
                    return Err(OwnershipError::CommitmentMismatch { expected: b.blue_score, computed: s.counter });
                }
                s
            }
        };
        self.states.insert(id, state);
        Ok(state)
    }

    pub fn get(&self, id: BlockId) -> Option<ChainIssuanceState> {
        self.states.get(&id).copied()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Real approved cap: 29,000,000,000 KCADE x 100,000,000 Kazmi.
    const CAP_KAZMI: u64 = 29_000_000_000 * 100_000_000;

    /// Toy nonincreasing finite schedule (NOT a proposed curve): 40 paid slots, then zero.
    const TOY_SLOTS: u64 = 40;
    fn toy_subsidy(slot: u64) -> u64 {
        if slot < TOY_SLOTS { 1_000 - slot * 7 } else { 0 }
    }
    fn toy_total() -> u64 {
        (0..TOY_SLOTS).map(toy_subsidy).sum()
    }
    fn toy_prefix(n: u64) -> u64 {
        (0..n.min(TOY_SLOTS)).map(toy_subsidy).sum()
    }

    struct Rng(u64);
    impl Rng {
        fn next(&mut self) -> u64 {
            self.0 ^= self.0 << 13;
            self.0 ^= self.0 >> 7;
            self.0 ^= self.0 << 17;
            self.0
        }
        fn below(&mut self, n: u64) -> u64 {
            self.next() % n
        }
    }

    /// Random DAG with parallel blocks, wide merges and stale competing branches.
    fn random_dag(seed: u64, n: usize) -> ModelDag {
        let mut rng = Rng(seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1);
        let mut dag = ModelDag::new(3);
        for _ in 0..n {
            let len = dag.blocks.len() as u64;
            let window = len.min(if rng.below(5) == 0 { 25 } else { 6 });
            let count = 1 + rng.below(3);
            let parents: Vec<BlockId> = (0..count).map(|_| len - 1 - rng.below(window)).collect();
            dag.add_block(&parents).unwrap();
        }
        dag
    }

    fn check_chain(dag: &ModelDag, tip: BlockId) -> ChainIssuanceState {
        let owners = dag.slot_owners(tip).unwrap();
        let state = replay_chain(dag, tip, &toy_subsidy).unwrap();
        // Slots are exactly the contiguous prefix 0..counter.
        assert_eq!(owners.len() as u64, state.counter);
        assert_eq!(state.counter, dag.blocks[tip as usize].blue_score);
        // Each block owns at most one slot on this chain.
        let unique: HashSet<_> = owners.iter().collect();
        assert_eq!(unique.len(), owners.len(), "a block owns two slots on chain to {tip}");
        // Red blocks of this chain own no slot.
        for c in dag.selected_chain(tip).unwrap() {
            for r in &dag.blocks[c as usize].mergeset_reds {
                assert!(!unique.contains(r), "red block {r} owns a slot");
            }
        }
        // Every owner is in the tip's past (or the tip's selected parent itself).
        for o in &owners {
            assert!(dag.in_past(*o, tip));
        }
        assert_eq!(state.issued, toy_prefix(state.counter));
        assert!(state.issued <= toy_total());
        state
    }

    #[test]
    fn m7_real_cap_fits_u64() {
        assert_eq!(CAP_KAZMI, 2_900_000_000_000_000_000);
        const { assert!(CAP_KAZMI < u64::MAX) };
        // Checked accumulation detects overflow instead of wrapping.
        let s = ChainIssuanceState { counter: 0, issued: u64::MAX - 1 };
        assert_eq!(s.advance(1, &|_| 2), Err(OwnershipError::IssuanceOverflow));
        let s = ChainIssuanceState { counter: u64::MAX, issued: 0 };
        assert_eq!(s.advance(2, &|_| 0), Err(OwnershipError::CounterOverflow));
    }

    #[test]
    fn m7_daa_score_mapping_double_pays_counterexample() {
        let mut dag = ModelDag::new(3);
        let a = dag.add_block(&[0]).unwrap();
        let b = dag.add_block(&[0]).unwrap();
        let m = dag.add_block(&[a, b]).unwrap();
        // a and b are parallel with equal score: a score-based mapping gives both the same slot.
        assert_eq!(dag.blocks[a as usize].blue_score, dag.blocks[b as usize].blue_score);
        let blues = &dag.blocks[m as usize].mergeset_blues;
        assert!(blues.contains(&a) && blues.contains(&b));
        // Ownership rule: distinct contiguous slots, merge skips the score by 2.
        // Selected parent is b (equal blue score, higher id): base owns slot 0, b slot 1, a slot 2.
        assert_eq!(dag.slot_owners(m).unwrap(), vec![0, b, a]);
        assert_eq!(dag.blocks[m as usize].blue_score - dag.blocks[b as usize].blue_score, 2);
        assert_eq!(replay_chain(&dag, m, &toy_subsidy).unwrap().issued, toy_prefix(3));
    }

    #[test]
    fn m7_random_dags_every_tip_unique_slots_and_bounded() {
        let mut saw_skip = false;
        let mut saw_red = false;
        let mut saw_saturation = false;
        for seed in 1..=120u64 {
            let dag = random_dag(seed, 90);
            for tip in 0..dag.blocks.len() as BlockId {
                let st = check_chain(&dag, tip);
                if st.counter >= TOY_SLOTS {
                    saw_saturation = true;
                    assert_eq!(st.issued, toy_total(), "saturated chain must issue exactly the schedule total");
                }
            }
            for b in &dag.blocks {
                saw_skip |= b.mergeset_blues.len() > 1;
                saw_red |= !b.mergeset_reds.is_empty();
            }
        }
        assert!(saw_skip && saw_red && saw_saturation, "generator must exercise merges, reds and saturation");
    }

    #[test]
    fn m7_reorg_between_competing_tips_never_exceeds_schedule() {
        for seed in 1..=60u64 {
            let dag = random_dag(seed, 80);
            let tips: Vec<BlockId> =
                (0..dag.blocks.len() as BlockId).filter(|&t| dag.blocks.iter().all(|b| !b.parents.contains(&t))).collect();
            // Switching the virtual chain between any two tips recomputes issuance from the
            // common chain; each resulting chain independently satisfies the cap.
            for &t1 in &tips {
                for &t2 in &tips {
                    let s1 = check_chain(&dag, t1);
                    let s2 = check_chain(&dag, t2);
                    let c1 = dag.selected_chain(t1).unwrap();
                    let c2 = dag.selected_chain(t2).unwrap();
                    let common = c1.iter().zip(&c2).take_while(|(a, b)| a == b).count();
                    let fork_state = replay_chain(&dag, c1[common - 1], &toy_subsidy).unwrap();
                    let reorged = resume_chain(&dag, fork_state, &c2[common..], &toy_subsidy).unwrap();
                    assert_eq!(reorged, s2);
                    assert!(s1.issued <= toy_total() && s2.issued <= toy_total());
                }
            }
        }
    }

    #[test]
    fn m7_pruning_resume_and_restart_equal_full_replay() {
        for seed in 1..=80u64 {
            let dag = random_dag(seed, 100);
            let tip = (dag.blocks.len() - 1) as BlockId;
            let chain = dag.selected_chain(tip).unwrap();
            let full = replay_chain(&dag, tip, &toy_subsidy).unwrap();
            for pp_index in 0..chain.len() {
                let pp_state = replay_chain(&dag, chain[pp_index], &toy_subsidy).unwrap();
                // Restart: persist and reload the pruning-point state.
                let restored = ChainIssuanceState::from_bytes(&pp_state.to_bytes()).unwrap();
                assert_eq!(restored, pp_state);
                let resumed = resume_chain(&dag, restored, &chain[pp_index + 1..], &toy_subsidy).unwrap();
                assert_eq!(resumed, full);
            }
        }
        assert_eq!(ChainIssuanceState::from_bytes(&[0u8; 15]), Err(OwnershipError::BadEncoding));
    }

    #[test]
    fn m7_forged_pruning_state_is_rejected_by_commitment() {
        let dag = random_dag(7, 60);
        let tip = (dag.blocks.len() - 1) as BlockId;
        let chain = dag.selected_chain(tip).unwrap();
        let mid = chain.len() / 2;
        let mut forged = replay_chain(&dag, chain[mid], &toy_subsidy).unwrap();
        forged.counter += 1; // claim one more slot than was actually assigned
        assert!(matches!(resume_chain(&dag, forged, &chain[mid + 1..], &toy_subsidy), Err(OwnershipError::CommitmentMismatch { .. })));
        // An `issued` forgery is not caught by the blue-score commitment alone: it needs the
        // issuance carrier/authentication from #175. Documented gap.
    }

    #[test]
    fn m7_ledger_replay_is_idempotent_and_order_independent() {
        for seed in 1..=40u64 {
            let dag = random_dag(seed, 70);
            let mut ledger = IssuanceLedger::default();
            for id in 0..dag.blocks.len() as BlockId {
                ledger.apply(&dag, id, &toy_subsidy).unwrap();
            }
            for id in 0..dag.blocks.len() as BlockId {
                let first = ledger.get(id).unwrap();
                assert_eq!(ledger.apply(&dag, id, &toy_subsidy).unwrap(), first);
                assert_eq!(first, replay_chain(&dag, id, &toy_subsidy).unwrap());
            }
            // Applying without the selected parent's state fails closed.
            let mut empty = IssuanceLedger::default();
            let last = (dag.blocks.len() - 1) as BlockId;
            assert!(matches!(empty.apply(&dag, last, &toy_subsidy), Err(OwnershipError::MissingParentState(_))));
        }
    }

    #[test]
    fn m7_saturation_exact_at_final_slot() {
        // Linear chain: one blue per chain block, so the counter steps through every slot.
        let mut dag = ModelDag::new(3);
        let mut tip = 0;
        for _ in 0..(TOY_SLOTS + 10) {
            tip = dag.add_block(&[tip]).unwrap();
            let st = check_chain(&dag, tip);
            assert_eq!(st.issued, toy_prefix(st.counter));
        }
        let st = replay_chain(&dag, tip, &toy_subsidy).unwrap();
        assert!(st.counter > TOY_SLOTS);
        assert_eq!(st.issued, toy_total());
    }
}
