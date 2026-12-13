//! KRN (KASCADE Reward Node) lifecycle, eligibility and selection model.
//!
//! # EXPERIMENTAL REFERENCE IMPLEMENTATION — NOT ACTIVE IN CONSENSUS
//!
//! * This module is **not** registered in `processes/mod.rs` and is **not** connected to
//!   coinbase, `finite_emission`, any store, RPC or P2P path. Nothing on any network calls it.
//!   It exists so the approved KRN design direction can be pinned down by tests.
//! * It does **not** yet match the final KRN requirements: payload/bond formats, real hashing,
//!   snapshot depth, seed derivation and per-block persistence are all unresolved.
//! * Std only, no crate dependencies: `rustc --edition 2024 --test krn.rs` builds and tests it.
//! * Re-implements the lost reference commit `e118661`, reconciled with owner decisions
//!   K-1..K-7 (`docs/OWNER_DECISIONS.md`, 2026-12-10).
//!
//! Owner decisions modelled:
//! * K-1: 30,000 KCADE collateral (exact), at most 300 eligible, 24 h activation, 7-day
//!   unbonding, 72 h qualification, ~30 min verification, 1 h grace, 24 h abandonment,
//!   **no slashing**, one winner per reward event takes the whole 8%.
//! * K-2: no KRN reward and no Standard Mode latch for reward units 1..=1,500; the reward-state
//!   function takes the reward unit as input.
//! * K-3: the 14-day minimum commitment is **removed**; unbonding may start at any time.
//! * K-4: activation (24 h) **followed by** 72 h continuous qualification; grace measured from
//!   the last successful verification; exceeding grace restarts qualification; abandonment
//!   after 24 continuous hours offline; abandoned KRNs requalify for 72 h without a second
//!   activation delay and lose their previous queue priority; FIFO eligibility by longest
//!   continuously qualified service with deterministic ordering; one equal ticket per eligible
//!   KRN; collateral-outpoint ids with domain separation; independent service key per KRN;
//!   shared reward destinations allowed; canonical byte-wise id ordering.
//! * K-5: liveness events are modelled as **signed heartbeats proving key liveness only**.
//!   They are not, and must not be described as, proof of peer service.
//! * K-6: durations are DAA-score counts at the 5 BPS target. The isolated grace amendment
//!   requires both the DAA and running-maximum PMT gaps to exceed one hour. This timing is
//!   **experimental** and is not activated on any network.
//! * K-7: the lottery seed is supplied by the caller (historical-block entropy is
//!   **experimental only**). Grinding, withholding, snapshot depth and unique reward-slot
//!   ownership are not validated here.

use std::collections::BTreeMap;

/// Kazmi per KCADE (M-6). Mirrors `SOMPI_PER_KASPA`; duplicated to keep this module std-only.
pub const KAZMI_PER_KCADE: u64 = 100_000_000;
/// Exact KRN collateral in Kazmi (K-1).
pub const KRN_COLLATERAL_KAZMI: u64 = 30_000 * KAZMI_PER_KCADE;
/// Maximum number of simultaneously eligible KRNs (K-1).
pub const MAX_ELIGIBLE_KRNS: usize = 300;
/// Reward units `1..=BOOTSTRAP_UNITS` never pay a KRN and never latch Standard Mode (K-2).
/// Mirrors `finite_emission::BOOTSTRAP_UNITS`.
pub const BOOTSTRAP_UNITS: u64 = 1_500;

/// DAA score per second at the 5 BPS target (K-6, experimental).
pub const DAA_PER_SECOND_5BPS: u64 = 5;

/// All KRN durations, in DAA-score units.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct KrnParams {
    /// Registration-maturity window (24 h). Owner clarification 2026-12-11: it runs
    /// concurrently with the uptime requirement, so heartbeats are accepted from registration
    /// and a KRN qualifies once both have elapsed (earliest reward eligibility after 72 h).
    pub activation: u64,
    /// Continuous verified service (uptime) required to qualify (72 h), counted from the first
    /// heartbeat of the current streak, which may fall inside the activation window.
    pub qualification: u64,
    /// Expected heartbeat cadence (~30 min). Informational: the model does not enforce spacing.
    pub verification_interval: u64,
    /// Maximum DAA-score gap since the last heartbeat before grace may lapse.
    /// Both this and the PMT gap must exceed one hour.
    pub grace: u64,
    /// Maximum gap, in past-median-time milliseconds, since the last successful heartbeat
    /// before qualification may restart (1 h). A lapse also requires the DAA gap to exceed
    /// [`KrnParams::grace`], so a slow chain alone cannot end grace.
    pub grace_pmt_ms: u64,
    /// Continuous offline time after which a KRN is abandoned (24 h).
    pub abandonment: u64,
    /// Unbonding delay before collateral is released (7 days).
    pub unbonding: u64,
}

impl KrnParams {
    /// Nominal durations at 5 BPS (1 s = 5 DAA).
    pub const fn five_bps() -> Self {
        const HOUR: u64 = 3_600 * DAA_PER_SECOND_5BPS;
        Self {
            activation: 24 * HOUR,
            qualification: 72 * HOUR,
            verification_interval: HOUR / 2,
            grace: HOUR,
            grace_pmt_ms: 3_600_000,
            abandonment: 24 * HOUR,
            unbonding: 7 * 24 * HOUR,
        }
    }
}

/// Past median time (ms) that corresponds to `daa` on an ideal 5 BPS chain: 200 ms per DAA.
/// Used by the DAA-only convenience API so legacy callers keep nominal behaviour.
pub const fn nominal_pmt_ms(daa: u64) -> u64 {
    daa.saturating_mul(1_000 / DAA_PER_SECOND_5BPS)
}

/// Consensus clock of one block: its DAA score and its past median time in milliseconds.
/// Both must be non-decreasing across applied blocks.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Clock {
    pub daa: u64,
    pub pmt_ms: u64,
}

impl Clock {
    pub const fn nominal(daa: u64) -> Self {
        Self { daa, pmt_ms: nominal_pmt_ms(daa) }
    }
}

/// 32-byte KRN identifier. Ordering is canonical byte-wise lexicographic (K-4).
pub type KrnId = [u8; 32];

/// Collateral outpoint (transaction id, output index).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Outpoint {
    pub transaction_id: [u8; 32],
    pub index: u32,
}

const KRN_ID_DOMAIN: &[u8] = b"KASCADE/KRN-ID/v0-PLACEHOLDER";

/// Domain-separated KRN id of a collateral outpoint.
///
/// PLACEHOLDER HASH: four FNV-1a-64 lanes with distinct seeds. It is deterministic and
/// domain-separated so tests can pin structure, but it is **not collision resistant** and makes
/// **no security claim**. Production must use the consensus hasher (`kaspa-hashes`) with an
/// approved domain tag.
pub fn krn_id(outpoint: &Outpoint) -> KrnId {
    let mut input = Vec::with_capacity(KRN_ID_DOMAIN.len() + 1 + 32 + 4);
    input.extend_from_slice(KRN_ID_DOMAIN);
    input.push(0);
    input.extend_from_slice(&outpoint.transaction_id);
    input.extend_from_slice(&outpoint.index.to_le_bytes());
    let mut id = [0u8; 32];
    for lane in 0..4u64 {
        let mut h: u64 = 0xcbf2_9ce4_8422_2325 ^ lane.wrapping_mul(0x9e37_79b9_7f4a_7c15);
        for &b in &input {
            h ^= b as u64;
            h = h.wrapping_mul(0x0000_0100_0000_01b3);
        }
        id[lane as usize * 8..lane as usize * 8 + 8].copy_from_slice(&h.to_be_bytes());
    }
    id
}

/// Lifecycle state of one KRN position. There is no slashing state.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum KrnState {
    /// Registered; activation completes at `until`. Heartbeats are accepted while activating
    /// (owner clarification 2026-12-11: activation and uptime run concurrently) and
    /// `streak_start` is the first heartbeat of the current continuous streak, if any.
    Activating { until: u64, streak_start: Option<u64> },
    /// Activated; `streak_start` is the first heartbeat of the current continuous streak.
    Qualifying { streak_start: Option<u64> },
    /// Met both requirements at `since` (72 h uptime and 24 h activation) and has not lapsed
    /// since.
    /// Eligible or waiting, depending on the 300 cap.
    Qualified { since: u64 },
    /// Offline for 24 continuous hours. A heartbeat restarts a 72 h qualification.
    Abandoned,
    /// Unbonding; the full collateral is released at `release_at`.
    Unbonding { release_at: u64 },
    /// Collateral fully returned to the owner.
    Released,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct KrnRecord {
    pub id: KrnId,
    /// Bonded amount. Never modified after registration (no slashing).
    pub collateral: u64,
    /// Independent service (heartbeat) key per KRN.
    pub service_key: [u8; 32],
    /// Reward destination script. May be shared between KRNs.
    pub reward_script: Vec<u8>,
    pub state: KrnState,
    /// DAA score of the last successful heartbeat.
    pub last_heartbeat: Option<u64>,
    /// Past median time (ms) of the block carrying the last successful heartbeat. Grace
    /// also uses this value, alongside the last-heartbeat DAA score.
    pub last_heartbeat_pmt: Option<u64>,
    /// Score at which activation completed (offline reference before any heartbeat).
    pub activated_at: Option<u64>,
    /// FIFO queue priority. Reassigned to the back of the queue on abandonment (K-4).
    pub queue_seq: u64,
}

impl KrnRecord {
    fn last_seen(&self) -> Option<u64> {
        self.last_heartbeat.or(self.activated_at)
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum KrnError {
    /// The event's DAA score is lower than the registry clock.
    OutOfOrder {
        now: u64,
        event: u64,
    },
    CollateralMismatch {
        expected: u64,
        got: u64,
    },
    DuplicateId,
    DuplicateServiceKey,
    UnknownKrn,
    ServiceKeyMismatch,
    /// A heartbeat at the same score as the previous accepted heartbeat.
    ReplayedHeartbeat,
    /// Unused since 2026-12-11: heartbeats are accepted while activating (activation and
    /// uptime run concurrently). Kept so error names stay stable for the differential driver.
    NotActivated,
    NotBonded,
    /// Selection input is not strictly ascending by id (duplicate ticket or non-canonical order).
    NonCanonicalEligibleSet,
    TooManyEligible,
    EmptyEligibleSet,
    /// A settling chain block was given no paid reward units.
    NoPaidUnits,
    /// A deadline (`score + duration`) does not fit in a `u64` DAA score.
    ScoreOverflow,
    /// A persisted registry encoding is malformed or violates a registry invariant.
    BadEncoding(&'static str),
}

/// `base + duration` as a deadline; `None` means the deadline is unreachable (overflow).
fn deadline(base: u64, duration: u64) -> Option<u64> {
    base.checked_add(duration)
}

/// Whether an optional deadline has been reached at `daa`. Unreachable deadlines never fire.
fn due(deadline: Option<u64>, daa: u64) -> bool {
    deadline.is_some_and(|d| d <= daa)
}

/// One KRN-relevant event carried by a block. All events of a block share the block's DAA
/// score and are applied in the canonical order of [`KrnEvent::canonical_key`], so the result
/// never depends on the order in which a miner placed them (replay determinism).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum KrnEvent {
    Register { outpoint: Outpoint, collateral: u64, service_key: [u8; 32], reward_script: Vec<u8> },
    Heartbeat { id: KrnId, service_key: [u8; 32] },
    Unbond { id: KrnId },
}

impl KrnEvent {
    /// Total order over events: registrations, then heartbeats, then unbonds; within a kind,
    /// byte-wise by KRN id, then by the remaining fields. MODEL PROPOSAL: the consensus
    /// intra-block order is not yet an owner decision.
    pub fn canonical_key(&self) -> (u8, KrnId, Vec<u8>) {
        match self {
            KrnEvent::Register { outpoint, collateral, service_key, reward_script } => {
                let mut rest = Vec::with_capacity(8 + 32 + reward_script.len());
                rest.extend_from_slice(&collateral.to_be_bytes());
                rest.extend_from_slice(service_key);
                rest.extend_from_slice(reward_script);
                (0, krn_id(outpoint), rest)
            }
            KrnEvent::Heartbeat { id, service_key } => (1, *id, service_key.to_vec()),
            KrnEvent::Unbond { id } => (2, *id, Vec::new()),
        }
    }
}

/// Deterministic KRN registry driven by events in non-decreasing DAA order.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct KrnRegistry {
    params: KrnParams,
    now: u64,
    now_pmt: u64,
    next_queue_seq: u64,
    records: BTreeMap<KrnId, KrnRecord>,
}

impl KrnRegistry {
    pub fn new(params: KrnParams) -> Self {
        Self { params, now: 0, now_pmt: 0, next_queue_seq: 0, records: BTreeMap::new() }
    }

    pub fn now(&self) -> u64 {
        self.now
    }

    pub fn now_pmt(&self) -> u64 {
        self.now_pmt
    }

    pub fn get(&self, id: &KrnId) -> Option<&KrnRecord> {
        self.records.get(id)
    }

    pub fn records(&self) -> impl Iterator<Item = &KrnRecord> {
        self.records.values()
    }

    /// [`KrnRegistry::advance_at`] with the nominal 5 BPS past median time for `daa`.
    pub fn advance(&mut self, daa: u64) -> Result<(), KrnError> {
        self.advance_at(Clock::nominal(daa))
    }

    /// Advance to `clock`, applying every due timeout. DAA deadlines (activation,
    /// qualification, abandonment, unbonding) fire at their exact score. Grace is evaluated
    /// against both DAA score and the clock's past median time; it is meant to be advanced once per block, and
    /// when a qualification deadline and a grace lapse both fall inside one step the lapse
    /// wins (the end state equals per-block stepping).
    ///
    /// Consensus PMT is **not** monotone along a chain: it is the average of the 11 central
    /// sampled timestamps, and a high sample leaving the window can lower it. The KRN grace clock is therefore the running maximum of PMT along the
    /// chain: a lower block PMT is clamped, never rejected, so a valid chain never stalls the
    /// registry and a PMT dip cannot extend or shorten grace.
    pub fn advance_at(&mut self, clock: Clock) -> Result<(), KrnError> {
        if clock.daa < self.now {
            return Err(KrnError::OutOfOrder { now: self.now, event: clock.daa });
        }
        let clock = Clock { daa: clock.daa, pmt_ms: clock.pmt_ms.max(self.now_pmt) };
        let p = self.params;
        for r in self.records.values_mut() {
            Self::advance_record(&p, r, clock);
        }
        self.now = clock.daa;
        self.now_pmt = clock.pmt_ms;
        Ok(())
    }

    /// Grace lapses only after both the DAA and running-maximum PMT gaps exceed one hour.
    /// Overflow in either deadline does not cause a lapse.
    fn grace_exceeded(p: &KrnParams, r: &KrnRecord, clock: Clock) -> bool {
        let last_daa = r.last_heartbeat.expect("heartbeat implies heartbeat DAA");
        let last_pmt = r.last_heartbeat_pmt.expect("heartbeat implies heartbeat PMT");
        last_daa.checked_add(p.grace).is_some_and(|d| clock.daa > d)
            && last_pmt.checked_add(p.grace_pmt_ms).is_some_and(|d| clock.pmt_ms > d)
    }

    fn advance_record(p: &KrnParams, r: &mut KrnRecord, clock: Clock) {
        let daa = clock.daa;
        loop {
            match r.state {
                KrnState::Activating { until, streak_start } if until <= daa => {
                    // The streak (if any) carries over; the Qualifying arm below judges lapse
                    // and completion against the same clock.
                    r.state = KrnState::Qualifying { streak_start };
                    r.activated_at = Some(until);
                }
                KrnState::Activating { until, streak_start: Some(_) } => {
                    if Self::grace_exceeded(p, r, clock) {
                        r.state = KrnState::Activating { until, streak_start: None };
                    }
                    return;
                }
                KrnState::Qualifying { streak_start: Some(start) } => {
                    // Lapse: both clock gaps since the last heartbeat exceed grace. Ties go to the lapse.
                    let qualified = deadline(start, p.qualification);
                    if Self::grace_exceeded(p, r, clock) {
                        r.state = KrnState::Qualifying { streak_start: None };
                    } else if let Some(q) = qualified.filter(|&q| q <= daa) {
                        // Both requirements: uptime complete and activation complete.
                        let since = q.max(r.activated_at.expect("activated"));
                        r.state = KrnState::Qualified { since };
                    } else {
                        return;
                    }
                }
                KrnState::Qualifying { streak_start: None } => {
                    let seen = r.last_seen().expect("activated");
                    if due(deadline(seen, p.abandonment), daa) {
                        r.state = KrnState::Abandoned;
                    } else {
                        return;
                    }
                }
                KrnState::Qualified { .. } => {
                    if Self::grace_exceeded(p, r, clock) {
                        // K-4: exceeding grace restarts qualification.
                        r.state = KrnState::Qualifying { streak_start: None };
                    } else {
                        return;
                    }
                }
                KrnState::Unbonding { release_at } if release_at <= daa => r.state = KrnState::Released,
                _ => return,
            }
        }
    }

    /// [`KrnRegistry::register_at`] at the nominal clock for `daa`.
    pub fn register(
        &mut self,
        daa: u64,
        outpoint: &Outpoint,
        collateral: u64,
        service_key: [u8; 32],
        reward_script: Vec<u8>,
    ) -> Result<KrnId, KrnError> {
        self.register_at(Clock::nominal(daa), outpoint, collateral, service_key, reward_script)
    }

    /// Register a KRN bonded by `outpoint` with exactly [`KRN_COLLATERAL_KAZMI`].
    pub fn register_at(
        &mut self,
        clock: Clock,
        outpoint: &Outpoint,
        collateral: u64,
        service_key: [u8; 32],
        reward_script: Vec<u8>,
    ) -> Result<KrnId, KrnError> {
        self.advance_at(clock)?;
        let daa = clock.daa;
        if collateral != KRN_COLLATERAL_KAZMI {
            return Err(KrnError::CollateralMismatch { expected: KRN_COLLATERAL_KAZMI, got: collateral });
        }
        let until = deadline(daa, self.params.activation).ok_or(KrnError::ScoreOverflow)?;
        let id = krn_id(outpoint);
        // Ids are permanent: one collateral outpoint can back at most one position, ever.
        if self.records.contains_key(&id) {
            return Err(KrnError::DuplicateId);
        }
        if self.records.values().any(|r| r.state != KrnState::Released && r.service_key == service_key) {
            return Err(KrnError::DuplicateServiceKey);
        }
        let queue_seq = self.take_queue_seq();
        self.records.insert(
            id,
            KrnRecord {
                id,
                collateral,
                service_key,
                reward_script,
                state: KrnState::Activating { until, streak_start: None },
                last_heartbeat: None,
                last_heartbeat_pmt: None,
                activated_at: None,
                queue_seq,
            },
        );
        Ok(id)
    }

    fn take_queue_seq(&mut self) -> u64 {
        let s = self.next_queue_seq;
        self.next_queue_seq += 1;
        s
    }

    /// Accept a heartbeat signed by the KRN's service key (signature verification is out of
    /// scope; the key is compared). Proves key liveness only (K-5).
    pub fn heartbeat(&mut self, daa: u64, id: &KrnId, service_key: &[u8; 32]) -> Result<(), KrnError> {
        self.heartbeat_at(Clock::nominal(daa), id, service_key)
    }

    /// Heartbeat in the block at `clock`; records both its DAA score and its PMT.
    pub fn heartbeat_at(&mut self, clock: Clock, id: &KrnId, service_key: &[u8; 32]) -> Result<(), KrnError> {
        self.advance_at(clock)?;
        let daa = clock.daa;
        let pmt = self.now_pmt; // clamped grace clock
        let seq = self.next_queue_seq;
        let r = self.records.get_mut(id).ok_or(KrnError::UnknownKrn)?;
        if &r.service_key != service_key {
            return Err(KrnError::ServiceKeyMismatch);
        }
        if r.last_heartbeat == Some(daa) {
            return Err(KrnError::ReplayedHeartbeat);
        }
        let mut new_seq = false;
        match r.state {
            KrnState::Activating { until, streak_start: None } => r.state = KrnState::Activating { until, streak_start: Some(daa) },
            KrnState::Activating { streak_start: Some(_), .. } => {}
            KrnState::Unbonding { .. } | KrnState::Released => return Err(KrnError::NotBonded),
            KrnState::Qualifying { streak_start: None } => r.state = KrnState::Qualifying { streak_start: Some(daa) },
            KrnState::Qualifying { streak_start: Some(_) } | KrnState::Qualified { .. } => {}
            KrnState::Abandoned => {
                // K-4: requalify for 72 h, no second activation delay, lose queue priority.
                r.state = KrnState::Qualifying { streak_start: Some(daa) };
                r.queue_seq = seq;
                new_seq = true;
            }
        }
        r.last_heartbeat = Some(daa);
        r.last_heartbeat_pmt = Some(pmt);
        if new_seq {
            self.next_queue_seq += 1;
        }
        Ok(())
    }

    /// Start unbonding. No minimum commitment (K-3). Collateral is never reduced.
    pub fn request_unbond(&mut self, daa: u64, id: &KrnId) -> Result<(), KrnError> {
        self.request_unbond_at(Clock::nominal(daa), id)
    }

    /// Start unbonding in the block at `clock`.
    pub fn request_unbond_at(&mut self, clock: Clock, id: &KrnId) -> Result<(), KrnError> {
        self.advance_at(clock)?;
        let daa = clock.daa;
        let unbonding = self.params.unbonding;
        let r = self.records.get_mut(id).ok_or(KrnError::UnknownKrn)?;
        match r.state {
            KrnState::Unbonding { .. } | KrnState::Released => Err(KrnError::NotBonded),
            _ => {
                let release_at = deadline(daa, unbonding).ok_or(KrnError::ScoreOverflow)?;
                r.state = KrnState::Unbonding { release_at };
                Ok(())
            }
        }
    }

    /// Collateral returned for a released position: always the full bonded amount.
    pub fn released_collateral(&self, id: &KrnId) -> Option<u64> {
        self.records.get(id).filter(|r| r.state == KrnState::Released).map(|r| r.collateral)
    }

    /// All qualified KRNs in priority order: longest continuous qualified service first,
    /// then queue priority, then id (byte-wise).
    fn qualified_in_priority_order(&self) -> Vec<&KrnRecord> {
        let mut q: Vec<&KrnRecord> = self.records.values().filter(|r| matches!(r.state, KrnState::Qualified { .. })).collect();
        q.sort_by_key(|r| {
            let since = match r.state {
                KrnState::Qualified { since } => since,
                _ => unreachable!(),
            };
            (since, r.queue_seq, r.id)
        });
        q
    }

    /// Eligible set (at most 300), in canonical byte-wise id order, as selection input.
    pub fn eligible_set(&self) -> Vec<(KrnId, Vec<u8>)> {
        let mut e: Vec<(KrnId, Vec<u8>)> =
            self.qualified_in_priority_order().into_iter().take(MAX_ELIGIBLE_KRNS).map(|r| (r.id, r.reward_script.clone())).collect();
        e.sort_by_key(|a| a.0);
        e
    }

    /// Qualified KRNs beyond the cap, in promotion order.
    pub fn waiting_queue(&self) -> Vec<KrnId> {
        self.qualified_in_priority_order().into_iter().skip(MAX_ELIGIBLE_KRNS).map(|r| r.id).collect()
    }

    /// Apply every KRN event of one block at the block's DAA score, in canonical order.
    ///
    /// Returns one result per event, in canonical order. A rejected event changes nothing; the
    /// accepted events of the block are still applied. (Whether a block carrying a rejected KRN
    /// event is itself invalid is a consensus-wiring decision outside this model.)
    pub fn apply_block(&mut self, daa: u64, events: &[KrnEvent]) -> Result<Vec<Result<(), KrnError>>, KrnError> {
        self.apply_block_at(Clock::nominal(daa), events)
    }

    /// [`KrnRegistry::apply_block`] for a block with an explicit past median time.
    pub fn apply_block_at(&mut self, clock: Clock, events: &[KrnEvent]) -> Result<Vec<Result<(), KrnError>>, KrnError> {
        self.advance_at(clock)?;
        let mut ordered: Vec<&KrnEvent> = events.iter().collect();
        ordered.sort_by_cached_key(|e| e.canonical_key());
        Ok(ordered
            .into_iter()
            .map(|e| match e {
                KrnEvent::Register { outpoint, collateral, service_key, reward_script } => {
                    self.register_at(clock, outpoint, *collateral, *service_key, reward_script.clone()).map(|_| ())
                }
                KrnEvent::Heartbeat { id, service_key } => self.heartbeat_at(clock, id, service_key),
                KrnEvent::Unbond { id } => self.request_unbond_at(clock, id),
            })
            .collect())
    }

    /// Check every structural invariant the state machine relies on. Holds after every
    /// accepted or rejected operation; [`KrnRegistry::decode`] enforces it on untrusted bytes.
    pub fn check_invariants(&self) -> Result<(), KrnError> {
        let bad = KrnError::BadEncoding;
        let mut keys = std::collections::BTreeSet::new();
        let mut seqs = std::collections::BTreeSet::new();
        for (k, r) in &self.records {
            if *k != r.id {
                return Err(bad("record key differs from id"));
            }
            if r.collateral != KRN_COLLATERAL_KAZMI {
                return Err(bad("collateral is not exactly 30,000 KCADE"));
            }
            if r.queue_seq >= self.next_queue_seq || !seqs.insert(r.queue_seq) {
                return Err(bad("queue sequence out of range or duplicated"));
            }
            if r.state != KrnState::Released && !keys.insert(r.service_key) {
                return Err(bad("service key shared by two bonded KRNs"));
            }
            if r.last_heartbeat.is_some_and(|h| h > self.now)
                || r.activated_at.is_some_and(|a| a > self.now)
                || r.last_heartbeat_pmt.is_some_and(|h| h > self.now_pmt)
            {
                return Err(bad("record timestamp is in the future"));
            }
            if r.last_heartbeat.is_some() != r.last_heartbeat_pmt.is_some() {
                return Err(bad("heartbeat score and heartbeat PMT disagree"));
            }
            match r.state {
                KrnState::Activating { until, streak_start } => {
                    let streak_bad = streak_start.is_some_and(|s| s > self.now || r.last_heartbeat.is_none_or(|h| h < s));
                    if until <= self.now || r.activated_at.is_some() || streak_bad {
                        return Err(bad("activating record is inconsistent"));
                    }
                }
                KrnState::Qualifying { streak_start: Some(start) } => {
                    if r.activated_at.is_none() || r.last_heartbeat.is_none_or(|h| h < start) || start > self.now {
                        return Err(bad("qualifying streak is inconsistent"));
                    }
                }
                KrnState::Qualifying { streak_start: None } | KrnState::Abandoned => {
                    if r.activated_at.is_none() {
                        return Err(bad("post-activation record has no activation score"));
                    }
                }
                KrnState::Qualified { since } => {
                    if r.activated_at.is_none() || r.last_heartbeat.is_none() || since > self.now {
                        return Err(bad("qualified record is inconsistent"));
                    }
                }
                KrnState::Unbonding { release_at } => {
                    if release_at <= self.now {
                        return Err(bad("unbonding record is past its release score"));
                    }
                }
                KrnState::Released => {}
            }
        }
        // Every due timeout must already have been applied at `now`.
        let mut copy = self.clone();
        copy.advance_at(Clock { daa: self.now, pmt_ms: self.now_pmt })?;
        if copy.records != self.records {
            return Err(bad("record has an unapplied timeout"));
        }
        Ok(())
    }

    /// Canonical byte encoding of the full registry (restart / per-block persistence model).
    /// MODEL FORMAT ONLY: not an approved consensus or storage format. Little-endian integers;
    /// records in ascending id order; parameters are not encoded and must be supplied on decode.
    pub fn encode(&self) -> Vec<u8> {
        let mut out = Vec::new();
        out.push(REGISTRY_ENCODING_VERSION);
        out.extend_from_slice(&self.now.to_le_bytes());
        out.extend_from_slice(&self.now_pmt.to_le_bytes());
        out.extend_from_slice(&self.next_queue_seq.to_le_bytes());
        out.extend_from_slice(&(self.records.len() as u32).to_le_bytes());
        for r in self.records.values() {
            out.extend_from_slice(&r.id);
            out.extend_from_slice(&r.collateral.to_le_bytes());
            out.extend_from_slice(&r.service_key);
            out.extend_from_slice(&(r.reward_script.len() as u32).to_le_bytes());
            out.extend_from_slice(&r.reward_script);
            let (tag, fields): (u8, &[u64]) = match r.state {
                KrnState::Activating { until, streak_start: None } => (0, &[until]),
                KrnState::Activating { until, streak_start: Some(start) } => (7, &[until, start]),
                KrnState::Qualifying { streak_start: Some(start) } => (1, &[start]),
                KrnState::Qualifying { streak_start: None } => (2, &[]),
                KrnState::Qualified { since } => (3, &[since]),
                KrnState::Abandoned => (4, &[]),
                KrnState::Unbonding { release_at } => (5, &[release_at]),
                KrnState::Released => (6, &[]),
            };
            out.push(tag);
            for v in fields {
                out.extend_from_slice(&v.to_le_bytes());
            }
            for opt in [r.last_heartbeat, r.last_heartbeat_pmt, r.activated_at] {
                match opt {
                    None => out.push(0),
                    Some(v) => {
                        out.push(1);
                        out.extend_from_slice(&v.to_le_bytes());
                    }
                }
            }
            out.extend_from_slice(&r.queue_seq.to_le_bytes());
        }
        out
    }

    /// Strict inverse of [`KrnRegistry::encode`]: rejects unknown versions or tags, truncation,
    /// trailing bytes, non-ascending ids and any state violating [`KrnRegistry::check_invariants`].
    pub fn decode(params: KrnParams, bytes: &[u8]) -> Result<Self, KrnError> {
        let mut c = Cursor { b: bytes };
        if c.u8()? != REGISTRY_ENCODING_VERSION {
            return Err(KrnError::BadEncoding("unknown encoding version"));
        }
        let now = c.u64()?;
        let now_pmt = c.u64()?;
        let next_queue_seq = c.u64()?;
        let n = c.u32()? as usize;
        let mut records = BTreeMap::new();
        let mut prev: Option<KrnId> = None;
        for _ in 0..n {
            let id: KrnId = c.take(32)?.try_into().unwrap();
            if prev.is_some_and(|p| p >= id) {
                return Err(KrnError::BadEncoding("record ids not strictly ascending"));
            }
            prev = Some(id);
            let collateral = c.u64()?;
            let service_key: [u8; 32] = c.take(32)?.try_into().unwrap();
            let len = c.u32()? as usize;
            let reward_script = c.take(len)?.to_vec();
            let state = match c.u8()? {
                0 => KrnState::Activating { until: c.u64()?, streak_start: None },
                7 => KrnState::Activating { until: c.u64()?, streak_start: Some(c.u64()?) },
                1 => KrnState::Qualifying { streak_start: Some(c.u64()?) },
                2 => KrnState::Qualifying { streak_start: None },
                3 => KrnState::Qualified { since: c.u64()? },
                4 => KrnState::Abandoned,
                5 => KrnState::Unbonding { release_at: c.u64()? },
                6 => KrnState::Released,
                _ => return Err(KrnError::BadEncoding("unknown state tag")),
            };
            let mut opt = || -> Result<Option<u64>, KrnError> {
                match c.u8()? {
                    0 => Ok(None),
                    1 => Ok(Some(c.u64()?)),
                    _ => Err(KrnError::BadEncoding("bad option tag")),
                }
            };
            let last_heartbeat = opt()?;
            let last_heartbeat_pmt = opt()?;
            let activated_at = opt()?;
            let queue_seq = c.u64()?;
            records.insert(
                id,
                KrnRecord {
                    id,
                    collateral,
                    service_key,
                    reward_script,
                    state,
                    last_heartbeat,
                    last_heartbeat_pmt,
                    activated_at,
                    queue_seq,
                },
            );
        }
        if !c.b.is_empty() {
            return Err(KrnError::BadEncoding("trailing bytes"));
        }
        let reg = Self { params, now, now_pmt, next_queue_seq, records };
        reg.check_invariants()?;
        Ok(reg)
    }
}

/// Version byte of the model registry encoding (1: adds PMT clock and heartbeat PMT;
/// 2: tag 7, an activating record with a running uptime streak;
/// 3: dual-clock grace semantics; v2 snapshots must not be reused).
pub const REGISTRY_ENCODING_VERSION: u8 = 3;

struct Cursor<'a> {
    b: &'a [u8],
}

impl<'a> Cursor<'a> {
    fn take(&mut self, n: usize) -> Result<&'a [u8], KrnError> {
        if self.b.len() < n {
            return Err(KrnError::BadEncoding("truncated"));
        }
        let (h, t) = self.b.split_at(n);
        self.b = t;
        Ok(h)
    }
    fn u8(&mut self) -> Result<u8, KrnError> {
        Ok(self.take(1)?[0])
    }
    fn u32(&mut self) -> Result<u32, KrnError> {
        Ok(u32::from_le_bytes(self.take(4)?.try_into().unwrap()))
    }
    fn u64(&mut self) -> Result<u64, KrnError> {
        Ok(u64::from_le_bytes(self.take(8)?.try_into().unwrap()))
    }
}

/// Unbiased winner index in `0..n` from a 32-byte seed (design section 9): Lemire's method on
/// each big-endian 64-bit word, then a 256-bit wide-multiply fallback.
pub fn select_index(seed: &[u8; 32], n: u64) -> u64 {
    assert!(n > 0, "select_index requires a non-empty set");
    let words: [u64; 4] = std::array::from_fn(|i| u64::from_be_bytes(seed[i * 8..i * 8 + 8].try_into().unwrap()));
    let threshold = n.wrapping_neg() % n; // 2^64 mod n
    for &w in &words {
        let m = w as u128 * n as u128;
        if (m as u64) >= threshold {
            return (m >> 64) as u64;
        }
    }
    // floor(x * n / 2^256), x = seed as a big-endian 256-bit integer.
    let mut carry: u128 = 0;
    for &w in words.iter().rev() {
        carry = (w as u128 * n as u128 + carry) >> 64;
    }
    carry as u64
}

/// Mirror of `finite_emission::KrnRewardState`, with the reward script as raw bytes.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum KrnRewardState {
    NoneRegistered,
    AllOffline,
    Eligible(Vec<u8>),
}

/// Reward state for one reward event, and the next `standard_mode_entered` flag (design
/// section 11). The flag must be stored per block and derived from the selected parent; it is
/// never a process-global latch.
///
/// `eligible` must be strictly ascending by id (one ticket per KRN, canonical order).
pub fn krn_reward_state(
    reward_unit: u64,
    standard_mode_entered: bool,
    eligible: &[(KrnId, Vec<u8>)],
    seed: &[u8; 32],
) -> Result<(KrnRewardState, bool), KrnError> {
    if eligible.len() > MAX_ELIGIBLE_KRNS {
        return Err(KrnError::TooManyEligible);
    }
    if eligible.windows(2).any(|w| w[0].0 >= w[1].0) {
        return Err(KrnError::NonCanonicalEligibleSet);
    }
    // K-2: no KRN reward and no latch during units 1..=1,500.
    if reward_unit <= BOOTSTRAP_UNITS {
        return Ok((KrnRewardState::NoneRegistered, standard_mode_entered));
    }
    if eligible.is_empty() {
        return Ok(if standard_mode_entered { (KrnRewardState::AllOffline, true) } else { (KrnRewardState::NoneRegistered, false) });
    }
    let winner = select_index(seed, eligible.len() as u64) as usize;
    Ok((KrnRewardState::Eligible(eligible[winner].1.clone()), true))
}

/// KRN reward state for one settling chain block (owner decision 2026-12-11: one KRN lottery
/// winner per settling block, isolated implementation only): one lottery per chain block (K-1 "one eligible KRN selected per block"),
/// evaluated at the highest reward unit the block settles. Required because coinbase outputs
/// are bounded by `ghostdag_k + 2`, so per-unit winners would not fit in one coinbase. Units
/// at or below 1,500 inside the same block are still Bootstrap; that split is applied by the
/// reward-accounting code, not here. `paid_units` must be non-empty.
pub fn krn_reward_state_for_settling_block(
    paid_units: &[u64],
    standard_mode_entered: bool,
    eligible: &[(KrnId, Vec<u8>)],
    seed: &[u8; 32],
) -> Result<(KrnRewardState, bool), KrnError> {
    let max_unit = *paid_units.iter().max().ok_or(KrnError::NoPaidUnits)?;
    krn_reward_state(max_unit, standard_mode_entered, eligible, seed)
}

/// ALTERNATIVE (superseded for coinbase use, see [`krn_reward_state_for_settling_block`]):
/// reward states for `count` consecutive reward units starting at `first_unit`, as paid by one
/// chain block under the M-7 proposal (#176: a chain block pays each blue of its mergeset, and
/// the `i`-th paid blue owns unit `first_unit + i`). Each unit draws its own winner from
/// `seed_for(unit)`; seed derivation (K-7 / E1) is not decided and is supplied by the caller.
/// The Standard Mode flag is threaded through the units in order, so the result equals applying
/// [`krn_reward_state`] one unit at a time. Returns the per-unit states and the flag after the
/// last unit.
pub fn krn_reward_states_for_units(
    first_unit: u64,
    count: u64,
    mut standard_mode_entered: bool,
    eligible: &[(KrnId, Vec<u8>)],
    seed_for: &dyn Fn(u64) -> [u8; 32],
) -> Result<(Vec<KrnRewardState>, bool), KrnError> {
    let mut states = Vec::with_capacity(count.min(1 << 16) as usize);
    for i in 0..count {
        let unit = first_unit.checked_add(i).ok_or(KrnError::ScoreOverflow)?;
        let (st, entered) = krn_reward_state(unit, standard_mode_entered, eligible, &seed_for(unit))?;
        standard_mode_entered = entered;
        states.push(st);
    }
    Ok((states, standard_mode_entered))
}

#[cfg(test)]
mod tests {
    use super::*;

    const P: KrnParams = KrnParams::five_bps();
    const H: u64 = 3_600 * DAA_PER_SECOND_5BPS;

    fn op(n: u32) -> Outpoint {
        let mut t = [0u8; 32];
        t[..4].copy_from_slice(&n.to_be_bytes());
        Outpoint { transaction_id: t, index: 0 }
    }

    fn key(n: u32) -> [u8; 32] {
        let mut k = [0xaau8; 32];
        k[..4].copy_from_slice(&n.to_be_bytes());
        k
    }

    fn reg(r: &mut KrnRegistry, daa: u64, n: u32) -> KrnId {
        r.register(daa, &op(n), KRN_COLLATERAL_KAZMI, key(n), vec![n as u8]).unwrap()
    }

    /// Heartbeats every 30 min from `from` to `to` inclusive.
    fn beat(r: &mut KrnRegistry, id: &KrnId, n: u32, from: u64, to: u64) {
        let mut t = from;
        while t <= to {
            r.heartbeat(t, id, &key(n)).unwrap();
            t += P.verification_interval;
        }
    }

    fn state(r: &KrnRegistry, id: &KrnId) -> KrnState {
        r.get(id).unwrap().state
    }

    #[test]
    fn krn_params_match_nominal_5bps_figures() {
        assert_eq!(P.verification_interval, 9_000);
        assert_eq!(P.grace, 18_000);
        assert_eq!(P.activation, 432_000);
        assert_eq!(P.abandonment, 432_000);
        assert_eq!(P.qualification, 1_296_000);
        assert_eq!(P.unbonding, 3_024_000);
        assert_eq!(KRN_COLLATERAL_KAZMI, 3_000_000_000_000);
    }

    #[test]
    fn krn_lifecycle_happy_path() {
        let mut r = KrnRegistry::new(P);
        let id = reg(&mut r, 100, 1);
        assert_eq!(state(&r, &id), KrnState::Activating { until: 100 + 24 * H, streak_start: None });
        // Owner clarification 2026-12-11: activation (24 h) and uptime (72 h) run concurrently,
        // so heartbeats are accepted from registration.
        beat(&mut r, &id, 1, 100, 100 + 24 * H - 1);
        assert_eq!(state(&r, &id), KrnState::Activating { until: 100 + 24 * H, streak_start: Some(100) });
        r.advance(100 + 24 * H).unwrap();
        assert_eq!(state(&r, &id), KrnState::Qualifying { streak_start: Some(100) });
        let next = r.get(&id).unwrap().last_heartbeat.unwrap() + P.verification_interval;
        beat(&mut r, &id, 1, next, 100 + 72 * H - 1);
        assert_eq!(state(&r, &id), KrnState::Qualifying { streak_start: Some(100) });
        assert!(r.eligible_set().is_empty());
        r.advance(100 + 72 * H).unwrap();
        assert_eq!(state(&r, &id), KrnState::Qualified { since: 100 + 72 * H });
        assert_eq!(r.eligible_set(), vec![(id, vec![1])]);
    }

    /// Earliest eligibility is 72 h after registration when every requirement holds, never 96 h.
    #[test]
    fn krn_timing_earliest_eligibility_is_72h_after_registration() {
        let reg_at = 1_000;
        let mut r = KrnRegistry::new(P);
        let id = reg(&mut r, reg_at, 1);
        // A heartbeat in the registration block itself starts the streak.
        beat(&mut r, &id, 1, reg_at, reg_at + 72 * H - 1);
        // One DAA before 72 h: not qualified, not eligible.
        r.advance(reg_at + 72 * H - 1).unwrap();
        assert!(matches!(state(&r, &id), KrnState::Qualifying { streak_start: Some(s) } if s == reg_at));
        assert!(r.eligible_set().is_empty());
        // Exactly 72 h: qualified and eligible.
        r.advance(reg_at + 72 * H).unwrap();
        assert_eq!(state(&r, &id), KrnState::Qualified { since: reg_at + 72 * H });
        assert_eq!(r.eligible_set().len(), 1);
        // The old sequential reading (24 h + 72 h = 96 h) is not what the model does.
        assert!(reg_at + 72 * H < reg_at + 96 * H);
    }

    /// Activation still binds: with an uptime requirement shorter than activation, a KRN
    /// qualifies only once activation completes.
    #[test]
    fn krn_timing_activation_binds_when_longer_than_uptime() {
        let p = KrnParams { activation: 10, qualification: 4, ..KrnParams::five_bps() };
        let mut r = KrnRegistry::new(p);
        let id = r.register(0, &op(1), KRN_COLLATERAL_KAZMI, key(1), vec![1]).unwrap();
        for t in 0..10 {
            r.heartbeat(t, &id, &key(1)).unwrap();
        }
        assert!(matches!(state(&r, &id), KrnState::Activating { streak_start: Some(0), .. }), "uptime done, activation not");
        assert!(r.eligible_set().is_empty());
        r.heartbeat(10, &id, &key(1)).unwrap();
        assert_eq!(state(&r, &id), KrnState::Qualified { since: 10 });
        r.check_invariants().unwrap();
    }

    /// The 72 h uptime counts from the first heartbeat of the current streak, wherever it falls.
    #[test]
    fn krn_timing_uptime_counts_from_first_heartbeat() {
        for first in [10 * H, 24 * H - 1, 24 * H, 30 * H] {
            let mut r = KrnRegistry::new(P);
            let id = reg(&mut r, 0, 1);
            r.advance(first).unwrap();
            beat(&mut r, &id, 1, first, first + 72 * H - 1);
            r.advance(first + 72 * H - 1).unwrap();
            assert!(r.eligible_set().is_empty(), "first heartbeat at {first}");
            r.advance(first + 72 * H).unwrap();
            assert_eq!(state(&r, &id), KrnState::Qualified { since: first + 72 * H }, "first heartbeat at {first}");
        }
    }

    /// The 1 h grace (past median time) applies inside the activation window too: a gap
    /// longer than grace restarts the uptime streak; exactly grace does not.
    #[test]
    fn krn_timing_grace_applies_during_activation() {
        let mut r = KrnRegistry::new(P);
        let id = reg(&mut r, 0, 1);
        r.heartbeat(0, &id, &key(1)).unwrap();
        r.heartbeat(P.grace, &id, &key(1)).unwrap(); // gap exactly grace: streak kept
        assert_eq!(state(&r, &id), KrnState::Activating { until: 24 * H, streak_start: Some(0) });
        let late = 2 * P.grace + 1; // gap grace + 1: streak lapses before this heartbeat
        r.heartbeat(late, &id, &key(1)).unwrap();
        assert_eq!(state(&r, &id), KrnState::Activating { until: 24 * H, streak_start: Some(late) });
        beat(&mut r, &id, 1, late + P.verification_interval, late + 72 * H);
        r.advance(late + 72 * H).unwrap();
        assert_eq!(state(&r, &id), KrnState::Qualified { since: late + 72 * H });
        r.check_invariants().unwrap();
    }

    /// 24 h abandonment and 7-day unbonding are unchanged by the clarification.
    #[test]
    fn krn_timing_abandonment_and_unbonding_unchanged() {
        // One heartbeat at registration, then silence: abandoned exactly 24 h later.
        let mut r = KrnRegistry::new(P);
        let id = reg(&mut r, 0, 1);
        r.heartbeat(0, &id, &key(1)).unwrap();
        r.advance(24 * H - 1).unwrap();
        assert_eq!(state(&r, &id), KrnState::Activating { until: 24 * H, streak_start: None });
        r.advance(24 * H).unwrap();
        assert_eq!(state(&r, &id), KrnState::Abandoned);
        // Never heartbeating: offline is counted from activation, abandoned at 48 h.
        let id2 = reg(&mut r, 24 * H, 2);
        r.advance(72 * H - 1).unwrap();
        assert_eq!(state(&r, &id2), KrnState::Qualifying { streak_start: None });
        r.advance(72 * H).unwrap();
        assert_eq!(state(&r, &id2), KrnState::Abandoned);
        // Unbonding while activating releases after exactly 7 days.
        let id3 = reg(&mut r, 72 * H, 3);
        r.heartbeat(72 * H, &id3, &key(3)).unwrap();
        r.request_unbond(72 * H + 1, &id3).unwrap();
        r.advance(72 * H + 1 + 7 * 24 * H - 1).unwrap();
        assert!(matches!(state(&r, &id3), KrnState::Unbonding { .. }));
        r.advance(72 * H + 1 + 7 * 24 * H).unwrap();
        assert_eq!(state(&r, &id3), KrnState::Released);
    }

    #[test]
    fn krn_encoding_round_trips_an_activating_streak() {
        let mut r = KrnRegistry::new(P);
        let a = reg(&mut r, 0, 1);
        let _b = reg(&mut r, 0, 2);
        r.heartbeat(5, &a, &key(1)).unwrap();
        let bytes = r.encode();
        assert_eq!(bytes[0], 3, "encoding version 3");
        let back = KrnRegistry::decode(P, &bytes).unwrap();
        assert_eq!(back, r);
        assert_eq!(back.encode(), bytes);
        // The v2 wire layout is similar but was produced under PMT-only grace. Never
        // silently reinterpret an old registry snapshot under the dual-clock rule.
        let mut prior_rule = bytes.clone();
        prior_rule[0] = 2;
        assert_eq!(KrnRegistry::decode(P, &prior_rule), Err(KrnError::BadEncoding("unknown encoding version")));
    }

    #[test]
    fn krn_grace_boundary_exact_and_one_past() {
        let mut r = KrnRegistry::new(P);
        let id = reg(&mut r, 0, 1);
        let s = 24 * H;
        beat(&mut r, &id, 1, s, s + 72 * H);
        let last = r.get(&id).unwrap().last_heartbeat.unwrap();
        assert!(matches!(state(&r, &id), KrnState::Qualified { .. }));
        // Exactly at grace: still qualified.
        r.advance(last + P.grace).unwrap();
        assert!(matches!(state(&r, &id), KrnState::Qualified { .. }));
        // One past grace: qualification restarts.
        r.advance(last + P.grace + 1).unwrap();
        assert_eq!(state(&r, &id), KrnState::Qualifying { streak_start: None });
        assert!(r.eligible_set().is_empty());
    }

    #[test]
    fn krn_qualification_restarts_after_lapse_during_streak() {
        let mut r = KrnRegistry::new(P);
        let id = reg(&mut r, 0, 1);
        let s = 24 * H;
        beat(&mut r, &id, 1, s, s + 10 * H);
        let gap_end = s + 10 * H + P.grace + 1;
        r.heartbeat(gap_end, &id, &key(1)).unwrap();
        assert_eq!(state(&r, &id), KrnState::Qualifying { streak_start: Some(gap_end) });
        beat(&mut r, &id, 1, gap_end + P.verification_interval, s + 72 * H - 1);
        // The original streak would have completed here; it was broken, so no qualification.
        r.advance(s + 72 * H).unwrap();
        assert_eq!(state(&r, &id), KrnState::Qualifying { streak_start: Some(gap_end) });
        let next = r.get(&id).unwrap().last_heartbeat.unwrap() + P.verification_interval;
        beat(&mut r, &id, 1, next, gap_end + 72 * H - 1);
        r.advance(gap_end + 72 * H).unwrap();
        assert_eq!(state(&r, &id), KrnState::Qualified { since: gap_end + 72 * H });
    }

    #[test]
    fn krn_lapse_wins_tie_with_qualification() {
        let mut r = KrnRegistry::new(P);
        let id = reg(&mut r, 0, 1);
        let s = 24 * H;
        // Last heartbeat placed so that lapse == qualification deadline.
        r.heartbeat(s, &id, &key(1)).unwrap();
        let last = s + 72 * H - P.grace - 1;
        r.heartbeat(last, &id, &key(1)).unwrap();
        r.advance(s + 72 * H).unwrap();
        assert_eq!(state(&r, &id), KrnState::Qualifying { streak_start: None });
    }

    #[test]
    fn krn_abandonment_at_24h_offline() {
        let mut r = KrnRegistry::new(P);
        let id = reg(&mut r, 0, 1);
        let s = 24 * H;
        beat(&mut r, &id, 1, s, s + 72 * H);
        let last = r.get(&id).unwrap().last_heartbeat.unwrap();
        r.advance(last + 24 * H - 1).unwrap();
        assert_eq!(state(&r, &id), KrnState::Qualifying { streak_start: None });
        r.advance(last + 24 * H).unwrap();
        assert_eq!(state(&r, &id), KrnState::Abandoned);
        // Never heartbeating after activation also abandons 24 h after activation.
        let id2 = reg(&mut r, last + 24 * H, 2);
        r.advance(last + 48 * H + 24 * H).unwrap();
        assert_eq!(state(&r, &id2), KrnState::Abandoned);
        // No slashing: collateral untouched.
        assert_eq!(r.get(&id).unwrap().collateral, KRN_COLLATERAL_KAZMI);
    }

    #[test]
    fn krn_heartbeat_after_abandonment_requalifies_72h_without_activation_delay() {
        let mut r = KrnRegistry::new(P);
        let id = reg(&mut r, 0, 1);
        r.advance(48 * H).unwrap();
        assert_eq!(state(&r, &id), KrnState::Abandoned);
        let t = 48 * H + 5;
        r.heartbeat(t, &id, &key(1)).unwrap();
        // Straight into qualification, not eligible yet, no second 24 h activation.
        assert_eq!(state(&r, &id), KrnState::Qualifying { streak_start: Some(t) });
        assert!(r.eligible_set().is_empty());
        beat(&mut r, &id, 1, t + P.verification_interval, t + 72 * H - 1);
        r.advance(t + 72 * H).unwrap();
        assert_eq!(state(&r, &id), KrnState::Qualified { since: t + 72 * H });
    }

    #[test]
    fn krn_requalification_loses_queue_priority() {
        let mut r = KrnRegistry::new(P);
        let a = reg(&mut r, 0, 1); // queue_seq 0
        let b = reg(&mut r, 0, 2); // queue_seq 1
        r.advance(48 * H).unwrap();
        assert_eq!(state(&r, &a), KrnState::Abandoned);
        assert_eq!(state(&r, &b), KrnState::Abandoned);
        let t = 48 * H;
        r.heartbeat(t, &a, &key(1)).unwrap();
        r.heartbeat(t, &b, &key(2)).unwrap();
        // A was ahead; after abandonment both are reassigned in heartbeat order, so A's old
        // priority is gone. Re-abandon only A to show it drops behind B.
        assert!(r.get(&a).unwrap().queue_seq > 1);
        let (sa, sb) = (r.get(&a).unwrap().queue_seq, r.get(&b).unwrap().queue_seq);
        assert!(sa < sb);
        // B keeps beating; A goes silent and is abandoned again.
        beat(&mut r, &b, 2, t + P.verification_interval, t + 24 * H);
        assert_eq!(state(&r, &a), KrnState::Abandoned);
        let t2 = t + 24 * H + 1;
        r.heartbeat(t2, &a, &key(1)).unwrap();
        assert!(r.get(&a).unwrap().queue_seq > r.get(&b).unwrap().queue_seq);
    }

    #[test]
    fn krn_lapsed_but_not_abandoned_keeps_queue_priority() {
        let mut r = KrnRegistry::new(P);
        let a = reg(&mut r, 0, 1);
        let s = 24 * H;
        r.heartbeat(s, &a, &key(1)).unwrap();
        let seq = r.get(&a).unwrap().queue_seq;
        r.heartbeat(s + P.grace + 1, &a, &key(1)).unwrap();
        assert_eq!(r.get(&a).unwrap().queue_seq, seq);
    }

    /// Build `count` KRNs qualified at the same score.
    fn qualified_registry(count: u32) -> (KrnRegistry, Vec<KrnId>, u64) {
        let mut r = KrnRegistry::new(P);
        let ids: Vec<KrnId> = (0..count).map(|n| reg(&mut r, 0, n)).collect();
        let s = 24 * H;
        let mut t = s;
        while t <= s + 72 * H {
            for (n, id) in ids.iter().enumerate() {
                r.heartbeat(t, id, &key(n as u32)).unwrap();
            }
            t += P.verification_interval;
        }
        (r, ids, t - P.verification_interval)
    }

    #[test]
    fn krn_cap_300_and_waiting_queue_promotion() {
        let (mut r, ids, last) = qualified_registry(303);
        assert_eq!(r.eligible_set().len(), MAX_ELIGIBLE_KRNS);
        // All qualified at the same score: priority falls to queue order (registration).
        assert_eq!(r.waiting_queue(), vec![ids[300], ids[301], ids[302]]);
        let eligible: Vec<KrnId> = r.eligible_set().into_iter().map(|e| e.0).collect();
        assert!(eligible.windows(2).all(|w| w[0] < w[1]), "canonical byte-wise order");
        assert!(!eligible.contains(&ids[300]));
        // Two eligible KRNs go silent past grace; the next two waiting KRNs are promoted in order.
        let mut t = last + P.verification_interval;
        while t <= last + P.grace + 1 {
            for (n, id) in ids.iter().enumerate().skip(2) {
                r.heartbeat(t, id, &key(n as u32)).unwrap();
            }
            t += P.verification_interval;
        }
        r.advance(last + P.grace + 1).unwrap();
        let eligible: Vec<KrnId> = r.eligible_set().into_iter().map(|e| e.0).collect();
        assert!(!eligible.contains(&ids[0]) && !eligible.contains(&ids[1]));
        assert!(eligible.contains(&ids[300]) && eligible.contains(&ids[301]));
        assert_eq!(r.waiting_queue(), vec![ids[302]]);
    }

    #[test]
    fn krn_priority_is_longest_continuous_qualified_service() {
        let mut r = KrnRegistry::new(P);
        let late = reg(&mut r, 0, 1); // registered first, qualifies later
        let early = reg(&mut r, 0, 2);
        let s = 24 * H;
        let mut t = s;
        while t <= s + 72 * H {
            r.heartbeat(t, &early, &key(2)).unwrap();
            r.heartbeat(t + 1, &late, &key(1)).unwrap();
            t += P.verification_interval;
        }
        r.advance(s + 72 * H + 1).unwrap();
        let order: Vec<KrnId> = r.qualified_in_priority_order().iter().map(|x| x.id).collect();
        assert_eq!(order, vec![early, late]);
    }

    #[test]
    fn krn_deterministic_ordering_and_tie_break() {
        let (r1, _, _) = qualified_registry(5);
        let (r2, _, _) = qualified_registry(5);
        assert_eq!(r1.eligible_set(), r2.eligible_set());
        assert_eq!(r1.qualified_in_priority_order(), r2.qualified_in_priority_order());
    }

    #[test]
    fn krn_collateral_must_be_exact() {
        let mut r = KrnRegistry::new(P);
        for bad in [KRN_COLLATERAL_KAZMI - 1, KRN_COLLATERAL_KAZMI + 1, 0, 2 * KRN_COLLATERAL_KAZMI] {
            assert_eq!(
                r.register(0, &op(1), bad, key(1), vec![]),
                Err(KrnError::CollateralMismatch { expected: KRN_COLLATERAL_KAZMI, got: bad })
            );
        }
        assert!(r.register(0, &op(1), KRN_COLLATERAL_KAZMI, key(1), vec![]).is_ok());
    }

    #[test]
    fn krn_duplicate_registration_and_same_outpoint_collision_rejected() {
        let mut r = KrnRegistry::new(P);
        reg(&mut r, 0, 1);
        // Same outpoint, different keys and script: same id, rejected.
        assert_eq!(r.register(1, &op(1), KRN_COLLATERAL_KAZMI, key(9), vec![9]), Err(KrnError::DuplicateId));
        // Same tx, different index: different id.
        let o = Outpoint { index: 1, ..op(1) };
        assert_ne!(krn_id(&o), krn_id(&op(1)));
        // Reused service key on a separate collateral is rejected (independent service key).
        assert_eq!(r.register(1, &op(2), KRN_COLLATERAL_KAZMI, key(1), vec![]), Err(KrnError::DuplicateServiceKey));
        // Shared reward destination is allowed.
        assert!(r.register(1, &op(3), KRN_COLLATERAL_KAZMI, key(3), vec![1]).is_ok());
    }

    #[test]
    fn krn_id_is_domain_separated() {
        let o = op(7);
        let mut raw = [0u8; 32];
        raw.copy_from_slice(&o.transaction_id);
        assert_ne!(krn_id(&o), raw);
        assert_eq!(krn_id(&o), krn_id(&op(7)));
    }

    #[test]
    fn krn_registration_while_unbonding_rejected() {
        let mut r = KrnRegistry::new(P);
        let id = reg(&mut r, 0, 1);
        r.request_unbond(10, &id).unwrap();
        assert_eq!(r.register(11, &op(1), KRN_COLLATERAL_KAZMI, key(1), vec![]), Err(KrnError::DuplicateId));
        assert_eq!(r.heartbeat(12, &id, &key(1)), Err(KrnError::NotBonded));
        assert_eq!(r.request_unbond(13, &id), Err(KrnError::NotBonded));
    }

    #[test]
    fn krn_unbonding_returns_full_collateral_without_minimum_commitment() {
        let mut r = KrnRegistry::new(P);
        let id = reg(&mut r, 0, 1);
        // K-3: unbonding may start immediately, even during activation.
        r.request_unbond(1, &id).unwrap();
        r.advance(1 + P.unbonding - 1).unwrap();
        assert_eq!(r.released_collateral(&id), None);
        r.advance(1 + P.unbonding).unwrap();
        assert_eq!(r.released_collateral(&id), Some(KRN_COLLATERAL_KAZMI));
        // Service key may be reused after release.
        assert!(r.register(1 + P.unbonding, &op(2), KRN_COLLATERAL_KAZMI, key(1), vec![]).is_ok());
    }

    #[test]
    fn krn_no_slashing_invariant_under_adversarial_schedule() {
        let mut r = KrnRegistry::new(P);
        let ids: Vec<KrnId> = (0..20).map(|n| reg(&mut r, 0, n)).collect();
        let mut x: u64 = 0x1234_5678;
        let mut t = 0;
        for _ in 0..5_000 {
            x ^= x << 13;
            x ^= x >> 7;
            x ^= x << 17;
            t += x % (3 * H);
            let n = (x >> 32) as usize % ids.len();
            let _ = match (x >> 8) % 11 {
                0 => r.request_unbond(t, &ids[n]),
                _ => r.heartbeat(t, &ids[n], &key(n as u32)),
            };
            for rec in r.records() {
                assert_eq!(rec.collateral, KRN_COLLATERAL_KAZMI);
            }
        }
        r.advance(t + P.unbonding).unwrap();
        for id in &ids {
            if let Some(c) = r.released_collateral(id) {
                assert_eq!(c, KRN_COLLATERAL_KAZMI);
            }
        }
    }

    #[test]
    fn krn_out_of_order_and_replayed_heartbeats_rejected() {
        let mut r = KrnRegistry::new(P);
        let id = reg(&mut r, 0, 1);
        let s = 24 * H;
        r.heartbeat(s + 100, &id, &key(1)).unwrap();
        assert_eq!(r.heartbeat(s + 100, &id, &key(1)), Err(KrnError::ReplayedHeartbeat));
        assert_eq!(r.heartbeat(s + 99, &id, &key(1)), Err(KrnError::OutOfOrder { now: s + 100, event: s + 99 }));
        assert_eq!(r.heartbeat(s + 101, &id, &key(2)), Err(KrnError::ServiceKeyMismatch));
        assert_eq!(r.heartbeat(s + 101, &[0u8; 32], &key(1)), Err(KrnError::UnknownKrn));
        // Rejected events do not alter state.
        assert_eq!(state(&r, &id), KrnState::Qualifying { streak_start: Some(s + 100) });
    }

    #[test]
    fn krn_advance_granularity_does_not_change_outcome() {
        let mut coarse = KrnRegistry::new(P);
        let mut fine = KrnRegistry::new(P);
        let a = reg(&mut coarse, 0, 1);
        reg(&mut fine, 0, 1);
        coarse.heartbeat(24 * H, &a, &key(1)).unwrap();
        fine.heartbeat(24 * H, &a, &key(1)).unwrap();
        coarse.advance(30 * 24 * H).unwrap();
        let mut t = 24 * H;
        while t <= 30 * 24 * H {
            fine.advance(t).unwrap();
            t += 997;
        }
        fine.advance(30 * 24 * H).unwrap();
        assert_eq!(state(&coarse, &a), state(&fine, &a));
    }

    #[test]
    fn krn_units_1_to_1500_never_reward_and_never_latch() {
        let e = vec![([1u8; 32], vec![1])];
        for unit in [1, 2, 750, 1_499, 1_500] {
            assert_eq!(krn_reward_state(unit, false, &e, &[0xab; 32]), Ok((KrnRewardState::NoneRegistered, false)));
            assert_eq!(krn_reward_state(unit, false, &[], &[0xab; 32]), Ok((KrnRewardState::NoneRegistered, false)));
        }
        assert_eq!(krn_reward_state(1_501, false, &e, &[0xab; 32]), Ok((KrnRewardState::Eligible(vec![1]), true)));
        assert_eq!(krn_reward_state(1_501, false, &[], &[0; 32]), Ok((KrnRewardState::NoneRegistered, false)));
        assert_eq!(krn_reward_state(1_502, true, &[], &[0; 32]), Ok((KrnRewardState::AllOffline, true)));
    }

    #[test]
    fn krn_selection_rejects_duplicate_or_unsorted_tickets() {
        let a = ([1u8; 32], vec![1]);
        let b = ([2u8; 32], vec![2]);
        assert_eq!(krn_reward_state(2_000, true, &[a.clone(), a.clone()], &[0; 32]), Err(KrnError::NonCanonicalEligibleSet));
        assert_eq!(krn_reward_state(2_000, true, &[b, a], &[0; 32]), Err(KrnError::NonCanonicalEligibleSet));
        let many: Vec<_> = (0..301u32)
            .map(|i| {
                let mut id = [0u8; 32];
                id[..4].copy_from_slice(&i.to_be_bytes());
                (id, vec![])
            })
            .collect();
        assert_eq!(krn_reward_state(2_000, true, &many, &[0; 32]), Err(KrnError::TooManyEligible));
    }

    #[test]
    fn krn_select_vectors() {
        let z = [0u8; 32];
        assert_eq!(select_index(&z, 3), 0);
        assert_eq!(select_index(&z, 300), 0);
        assert_eq!(select_index(&z, 256), 0);
        assert_eq!(select_index(&[0xff; 32], 300), 299);
        assert_eq!(select_index(&[0xff; 32], 1), 0);
        assert_eq!(select_index(&[0xab; 32], 300), 201);
        assert_eq!(select_index(&[0xab; 32], 7), 4);
        let mut h = [0u8; 32];
        h[0] = 0x80;
        assert_eq!(select_index(&h, 300), 150);
        assert_eq!(select_index(&h, 2), 1);
        let mut w1 = [0u8; 32];
        w1[8..16].copy_from_slice(&[0xff; 8]);
        assert_eq!(select_index(&w1, 300), 299);
        let mut rej = [0u8; 32];
        for i in 0..4 {
            rej[i * 8..i * 8 + 8].copy_from_slice(&0x2fc9_62fc_962f_c963u64.to_be_bytes());
        }
        assert_eq!(select_index(&rej, 300), 56);
    }

    fn splitmix_seed(i: u64) -> [u8; 32] {
        let mut s = i;
        let mut out = [0u8; 32];
        for k in 0..4 {
            s = s.wrapping_add(0x9e37_79b9_7f4a_7c15);
            let mut z = s;
            z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
            z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
            z ^= z >> 31;
            out[k * 8..k * 8 + 8].copy_from_slice(&z.to_be_bytes());
        }
        out
    }

    #[test]
    fn krn_lottery_deterministic_and_uniform_one_ticket_each() {
        for i in 0..100 {
            assert_eq!(select_index(&splitmix_seed(i), 300), select_index(&splitmix_seed(i), 300));
        }
        let mut b300 = [0u32; 300];
        for i in 0..300_000 {
            b300[select_index(&splitmix_seed(i), 300) as usize] += 1;
        }
        assert!(b300.iter().all(|&c| c.abs_diff(1_000) <= 200), "{:?}", b300.iter().minmax());
        let mut b7 = [0u32; 7];
        for i in 0..70_000 {
            b7[select_index(&splitmix_seed(i), 7) as usize] += 1;
        }
        assert!(b7.iter().all(|&c| c.abs_diff(10_000) <= 500), "{b7:?}");
        // The winner takes the whole 8%: exactly one script is returned.
        let e: Vec<_> = (0..7u8).map(|i| ([i; 32], vec![i])).collect();
        let (st, entered) = krn_reward_state(5_000, false, &e, &splitmix_seed(3)).unwrap();
        assert!(entered);
        assert!(matches!(st, KrnRewardState::Eligible(ref s) if s.len() == 1));
    }

    // ---------------------------------------------------------------------------------------
    // Continuation tests (2026-12-10 restart): overflow, block application, replay, restart,
    // decoding, uptime, queue, fairness, unit attribution and adversarial identity.
    // ---------------------------------------------------------------------------------------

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

    fn ev_reg(n: u32) -> KrnEvent {
        KrnEvent::Register { outpoint: op(n), collateral: KRN_COLLATERAL_KAZMI, service_key: key(n), reward_script: vec![n as u8] }
    }
    fn ev_beat(n: u32) -> KrnEvent {
        KrnEvent::Heartbeat { id: krn_id(&op(n)), service_key: key(n) }
    }

    /// Random block schedule over `ids` KRN slots. Includes invalid events (wrong collateral,
    /// wrong key, unknown id, duplicate registration, double heartbeat) on purpose.
    fn random_blocks(seed: u64, ids: u32, blocks: usize) -> Vec<(u64, Vec<KrnEvent>)> {
        let mut rng = Rng(seed);
        let mut t = 0u64;
        let mut out = Vec::new();
        for _ in 0..blocks {
            t += rng.below(2 * H);
            let mut evs = Vec::new();
            for _ in 0..rng.below(6) {
                let n = rng.below(ids as u64) as u32;
                evs.push(match rng.below(20) {
                    0..=1 => ev_reg(n),
                    2 => KrnEvent::Register {
                        outpoint: op(n),
                        collateral: KRN_COLLATERAL_KAZMI - 1,
                        service_key: key(n),
                        reward_script: vec![],
                    },
                    3 => KrnEvent::Register {
                        outpoint: op(n),
                        collateral: KRN_COLLATERAL_KAZMI,
                        service_key: key(n + 1),
                        reward_script: vec![],
                    },
                    4 => KrnEvent::Unbond { id: krn_id(&op(n)) },
                    5 => KrnEvent::Heartbeat { id: krn_id(&op(n)), service_key: key(n + 1) },
                    6 => KrnEvent::Heartbeat { id: [0xee; 32], service_key: key(n) },
                    _ => ev_beat(n),
                });
            }
            out.push((t, evs));
        }
        out
    }

    fn replay(blocks: &[(u64, Vec<KrnEvent>)]) -> KrnRegistry {
        let mut r = KrnRegistry::new(P);
        for (t, evs) in blocks {
            r.apply_block(*t, evs).unwrap();
        }
        r
    }

    #[test]
    fn krn_overflowing_scores_fail_closed_without_panicking() {
        let mut r = KrnRegistry::new(P);
        assert_eq!(r.register(u64::MAX - 1, &op(1), KRN_COLLATERAL_KAZMI, key(1), vec![]), Err(KrnError::ScoreOverflow));
        assert!(r.get(&krn_id(&op(1))).is_none(), "rejected registration leaves no record");
        // Activation ends exactly at u64::MAX; every later deadline is unreachable.
        let mut r = KrnRegistry::new(P);
        let id = r.register(u64::MAX - P.activation, &op(2), KRN_COLLATERAL_KAZMI, key(2), vec![]).unwrap();
        r.advance(u64::MAX).unwrap();
        assert_eq!(state(&r, &id), KrnState::Qualifying { streak_start: None });
        r.heartbeat(u64::MAX, &id, &key(2)).unwrap();
        r.advance(u64::MAX).unwrap();
        assert_eq!(state(&r, &id), KrnState::Qualifying { streak_start: Some(u64::MAX) });
        assert_eq!(r.request_unbond(u64::MAX, &id), Err(KrnError::ScoreOverflow));
        assert_eq!(state(&r, &id), KrnState::Qualifying { streak_start: Some(u64::MAX) });
        r.check_invariants().unwrap();
        // Lapse deadline overflowing (last + grace + 1 > MAX) never fires, and does not let
        // a qualification deadline that does fit be skipped.
        let mut r = KrnRegistry::new(P);
        let id = reg(&mut r, 0, 3);
        let start = u64::MAX - P.qualification;
        r.heartbeat_at(Clock { daa: start, pmt_ms: 1_000 }, &id, &key(3)).unwrap();
        // Long silence in both clocks is a lapse even near the top of the DAA range.
        r.advance_at(Clock { daa: start + P.grace + 1, pmt_ms: 1_000 + P.grace_pmt_ms + 1 }).unwrap();
        assert_eq!(state(&r, &id), KrnState::Qualifying { streak_start: None });
        // A heartbeat PMT so high that `pmt + grace` overflows never lapses and never panics.
        let mut r = KrnRegistry::new(P);
        let id = reg(&mut r, 0, 4);
        r.heartbeat_at(Clock { daa: 24 * H, pmt_ms: u64::MAX - 10 }, &id, &key(4)).unwrap();
        r.advance_at(Clock { daa: 24 * H + 1, pmt_ms: u64::MAX }).unwrap();
        assert_eq!(state(&r, &id), KrnState::Qualifying { streak_start: Some(24 * H) });
    }

    #[test]
    fn krn_apply_block_is_independent_of_event_order() {
        for seed in 1..=40u64 {
            let blocks = random_blocks(seed * 7919, 12, 120);
            let mut fwd = KrnRegistry::new(P);
            let mut rev = KrnRegistry::new(P);
            let mut rot = KrnRegistry::new(P);
            for (t, evs) in &blocks {
                let a = fwd.apply_block(*t, evs).unwrap();
                let mut r2 = evs.clone();
                r2.reverse();
                let b = rev.apply_block(*t, &r2).unwrap();
                let mut r3 = evs.clone();
                if !r3.is_empty() {
                    let k = (*t as usize) % r3.len();
                    r3.rotate_left(k);
                }
                let c = rot.apply_block(*t, &r3).unwrap();
                assert_eq!(a, b);
                assert_eq!(a, c);
                assert_eq!(fwd, rev);
                assert_eq!(fwd, rot);
            }
            assert_eq!(fwd.encode(), rev.encode());
        }
    }

    #[test]
    fn krn_conflicting_registrations_in_one_block_resolve_canonically() {
        // Same collateral outpoint, two different service keys in one block: the canonical
        // order decides, not the miner's placement.
        let a = KrnEvent::Register { outpoint: op(5), collateral: KRN_COLLATERAL_KAZMI, service_key: key(9), reward_script: vec![9] };
        let b = KrnEvent::Register { outpoint: op(5), collateral: KRN_COLLATERAL_KAZMI, service_key: key(8), reward_script: vec![8] };
        let mut r1 = KrnRegistry::new(P);
        let mut r2 = KrnRegistry::new(P);
        let res1 = r1.apply_block(10, &[a.clone(), b.clone()]).unwrap();
        let res2 = r2.apply_block(10, &[b, a]).unwrap();
        assert_eq!(res1, vec![Ok(()), Err(KrnError::DuplicateId)]);
        assert_eq!(res1, res2);
        assert_eq!(r1, r2);
        // key(8) < key(9) byte-wise, so the key(8) registration wins.
        assert_eq!(r1.get(&krn_id(&op(5))).unwrap().service_key, key(8));
    }

    #[test]
    fn krn_abandoned_requalification_queue_order_is_canonical_within_a_block() {
        // Two abandoned KRNs heartbeat in the same block; their new queue positions follow
        // id order whatever the event order.
        let mut base = KrnRegistry::new(P);
        base.apply_block(0, &[ev_reg(1), ev_reg(2)]).unwrap();
        base.advance(48 * H).unwrap();
        let mut x = base.clone();
        let mut y = base.clone();
        x.apply_block(48 * H, &[ev_beat(1), ev_beat(2)]).unwrap();
        y.apply_block(48 * H, &[ev_beat(2), ev_beat(1)]).unwrap();
        assert_eq!(x, y);
    }

    #[test]
    fn krn_reorg_to_competing_branch_equals_fresh_replay() {
        for seed in 1..=20u64 {
            let prefix = random_blocks(seed, 10, 80);
            let fork_t = prefix.last().unwrap().0;
            let shift = |bs: Vec<(u64, Vec<KrnEvent>)>| bs.into_iter().map(|(t, e)| (t + fork_t + 1, e)).collect::<Vec<_>>();
            let branch_a = shift(random_blocks(seed ^ 0xaaaa, 10, 60));
            let branch_b = shift(random_blocks(seed ^ 0xbbbb, 10, 60));

            let at_fork = replay(&prefix);
            let stored_fork = at_fork.encode();
            let mut live = at_fork.clone();
            for (t, evs) in &branch_a {
                live.apply_block(*t, evs).unwrap();
            }
            let a_tip = live.clone();
            // Reorg: restore the fork-point state from its persisted bytes and apply B.
            let mut reorged = KrnRegistry::decode(P, &stored_fork).unwrap();
            for (t, evs) in &branch_b {
                reorged.apply_block(*t, evs).unwrap();
            }
            let fresh_b = replay(&[prefix.clone(), branch_b.clone()].concat());
            assert_eq!(reorged, fresh_b);
            assert_eq!(reorged.encode(), fresh_b.encode());
            // Reorg back to A reproduces the earlier A tip exactly.
            let mut back = KrnRegistry::decode(P, &stored_fork).unwrap();
            for (t, evs) in &branch_a {
                back.apply_block(*t, evs).unwrap();
            }
            assert_eq!(back, a_tip);
        }
    }

    #[test]
    fn krn_restart_at_every_block_matches_uninterrupted_run() {
        let blocks = random_blocks(0x5eed, 16, 400);
        let mut restarted = KrnRegistry::new(P);
        for (t, evs) in &blocks {
            restarted.apply_block(*t, evs).unwrap();
            let bytes = restarted.encode();
            restarted = KrnRegistry::decode(P, &bytes).unwrap();
            assert_eq!(restarted.encode(), bytes, "encoding is canonical");
        }
        assert_eq!(restarted, replay(&blocks));
    }

    #[test]
    fn krn_invariants_hold_under_random_schedules() {
        for seed in 1..=30u64 {
            let mut r = KrnRegistry::new(P);
            for (t, evs) in random_blocks(seed * 104_729, 24, 300) {
                r.apply_block(t, &evs).unwrap();
                r.check_invariants().unwrap();
                let qualified = r.records().filter(|x| matches!(x.state, KrnState::Qualified { .. })).count();
                let eligible = r.eligible_set();
                let waiting = r.waiting_queue();
                assert!(eligible.len() <= MAX_ELIGIBLE_KRNS);
                assert_eq!(eligible.len() + waiting.len(), qualified);
                assert!(eligible.windows(2).all(|w| w[0].0 < w[1].0));
                for (id, _) in &eligible {
                    assert!(matches!(state(&r, id), KrnState::Qualified { .. }));
                    assert!(!waiting.contains(id));
                }
                assert!(r.records().all(|x| x.collateral == KRN_COLLATERAL_KAZMI));
            }
        }
    }

    fn sample_registry() -> KrnRegistry {
        let (mut r, ids, last) = qualified_registry(4);
        r.request_unbond(last + 1, &ids[3]).unwrap();
        reg(&mut r, last + 2, 10);
        r.advance(last + 3).unwrap();
        r
    }

    fn rejects(r: &KrnRegistry) {
        assert!(matches!(KrnRegistry::decode(P, &r.encode()), Err(KrnError::BadEncoding(_))), "{r:?}");
    }

    #[test]
    fn krn_decode_rejects_malformed_or_inconsistent_state() {
        let good = sample_registry();
        let bytes = good.encode();
        assert_eq!(KrnRegistry::decode(P, &bytes).unwrap(), good);
        // Every truncation and any trailing byte is rejected, never a panic.
        for cut in 0..bytes.len() {
            assert!(KrnRegistry::decode(P, &bytes[..cut]).is_err(), "prefix {cut}");
        }
        let mut long = bytes.clone();
        long.push(0);
        assert_eq!(KrnRegistry::decode(P, &long), Err(KrnError::BadEncoding("trailing bytes")));
        let mut v = bytes.clone();
        v[0] = 0;
        assert_eq!(KrnRegistry::decode(P, &v), Err(KrnError::BadEncoding("unknown encoding version")));
        // Single-byte corruption anywhere never panics.
        for i in 0..bytes.len() {
            let mut m = bytes.clone();
            m[i] ^= 0x5a;
            let _ = KrnRegistry::decode(P, &m);
        }

        let first = *good.records.keys().next().unwrap();
        let mut bad = good.clone();
        bad.records.get_mut(&first).unwrap().collateral -= 1; // slashing-like reduction
        rejects(&bad);
        let mut bad = good.clone();
        let rec = bad.records.get_mut(&first).unwrap();
        rec.state = KrnState::Qualified { since: 0 };
        rec.last_heartbeat = None;
        rejects(&bad);
        let mut bad = good.clone();
        bad.records.get_mut(&first).unwrap().queue_seq = bad.next_queue_seq;
        rejects(&bad);
        let mut bad = good.clone();
        let keys: Vec<KrnId> = bad.records.keys().copied().collect();
        let k0 = bad.records[&keys[0]].service_key;
        let other = keys.iter().find(|k| bad.records[*k].state != KrnState::Released && **k != keys[0]).copied().unwrap();
        bad.records.get_mut(&other).unwrap().service_key = k0;
        rejects(&bad);
        let mut bad = good.clone();
        bad.records.get_mut(&first).unwrap().state = KrnState::Activating { until: bad.now, streak_start: None };
        rejects(&bad);
        let mut bad = good.clone();
        bad.records.get_mut(&first).unwrap().last_heartbeat = Some(bad.now + 1);
        rejects(&bad);
        // A Qualified record whose grace already expired (unapplied timeout) is rejected.
        let mut bad = good.clone();
        let qid = *bad.records.iter().find(|(_, x)| matches!(x.state, KrnState::Qualified { .. })).unwrap().0;
        let rec = bad.records.get_mut(&qid).unwrap();
        rec.last_heartbeat = Some(0);
        rec.last_heartbeat_pmt = Some(0);
        rejects(&bad);
        // Heartbeat score without heartbeat PMT (or the reverse) is rejected.
        let mut bad = good.clone();
        bad.records.get_mut(&qid).unwrap().last_heartbeat_pmt = None;
        rejects(&bad);
        let mut bad = good.clone();
        bad.records.get_mut(&qid).unwrap().last_heartbeat_pmt = Some(bad.now_pmt + 1);
        rejects(&bad);
        // Records out of canonical order in the byte stream are rejected.
        let mut swapped = good.clone();
        let ids: Vec<KrnId> = swapped.records.keys().copied().collect();
        let mut enc = swapped.encode();
        let hdr = 1 + 8 + 8 + 8 + 4;
        let rec_len = |r: &KrnRecord| {
            32 + 8
                + 32
                + 4
                + r.reward_script.len()
                + 1
                + {
                    match r.state {
                        KrnState::Abandoned | KrnState::Released | KrnState::Qualifying { streak_start: None } => 0,
                        _ => 8,
                    }
                }
                + 3
                + r.last_heartbeat.map_or(0, |_| 8)
                + r.last_heartbeat_pmt.map_or(0, |_| 8)
                + r.activated_at.map_or(0, |_| 8)
                + 8
        };
        let l0 = rec_len(&swapped.records[&ids[0]]);
        let l1 = rec_len(&swapped.records[&ids[1]]);
        let r0 = enc[hdr..hdr + l0].to_vec();
        let r1 = enc[hdr + l0..hdr + l0 + l1].to_vec();
        enc.splice(hdr..hdr + l0 + l1, r1.into_iter().chain(r0));
        assert_eq!(KrnRegistry::decode(P, &enc), Err(KrnError::BadEncoding("record ids not strictly ascending")));
        swapped.records.clear();
        assert!(KrnRegistry::decode(P, &swapped.encode()).is_ok());
    }

    /// Heartbeats at `cadence` from activation until `until`; returns the final state.
    fn run_cadence(cadence: u64, until: u64) -> (KrnRegistry, KrnId) {
        let mut r = KrnRegistry::new(P);
        let id = reg(&mut r, 0, 1);
        let mut t = 24 * H;
        while t <= until {
            r.heartbeat(t, &id, &key(1)).unwrap();
            t += cadence;
        }
        r.advance(until).unwrap();
        (r, id)
    }

    #[test]
    fn krn_uptime_nominal_cadence_holds_qualification_for_30_days() {
        let end = 24 * H + 30 * 24 * H;
        let (r, id) = run_cadence(P.verification_interval, end);
        assert_eq!(state(&r, &id), KrnState::Qualified { since: 24 * H + 72 * H });
        assert_eq!(r.eligible_set().len(), 1);
    }

    #[test]
    fn krn_uptime_cadence_at_exact_grace_qualifies_and_one_past_never_does() {
        // Spacing is not enforced; only the 1 h grace is. Exactly-grace spacing keeps the streak.
        let (r, id) = run_cadence(P.grace, 24 * H + 80 * H);
        assert_eq!(state(&r, &id), KrnState::Qualified { since: 24 * H + 72 * H });
        let (r, id) = run_cadence(P.grace + 1, 24 * H + 200 * H);
        assert!(matches!(state(&r, &id), KrnState::Qualifying { .. }));
        assert!(r.eligible_set().is_empty());
    }

    #[test]
    fn krn_uptime_jittered_heartbeats_within_grace_qualify() {
        let mut rng = Rng(42);
        let mut r = KrnRegistry::new(P);
        let id = reg(&mut r, 0, 1);
        let mut t = 24 * H;
        let target = 24 * H + 72 * H;
        while t < target + H {
            r.heartbeat(t, &id, &key(1)).unwrap();
            t += 1 + rng.below(P.grace); // gap in 1..=grace
        }
        assert!(r.now() >= target);
        assert_eq!(state(&r, &id), KrnState::Qualified { since: target });
    }

    #[test]
    fn krn_heartbeat_spam_gives_no_advantage() {
        let mut r = KrnRegistry::new(P);
        let spam = reg(&mut r, 0, 1);
        let honest = reg(&mut r, 0, 2);
        let s = 24 * H;
        let mut t = s;
        while t <= s + 72 * H {
            r.heartbeat(t, &honest, &key(2)).unwrap();
            for k in 0..P.verification_interval.min(50) {
                r.heartbeat(t + k, &spam, &key(1)).unwrap();
            }
            t += P.verification_interval;
        }
        r.advance(r.now().max(s + 72 * H)).unwrap();
        assert_eq!(state(&r, &spam), KrnState::Qualified { since: s + 72 * H });
        assert_eq!(state(&r, &spam), state(&r, &honest));
        // Equal service: priority falls to the registration queue, not heartbeat volume.
        let order: Vec<KrnId> = r.qualified_in_priority_order().iter().map(|x| x.id).collect();
        assert_eq!(order, vec![spam, honest]);
    }

    #[test]
    fn krn_queue_exactly_300_has_no_waiting_and_unbond_promotes_next() {
        let (mut r, ids, last) = qualified_registry(301);
        assert_eq!(r.waiting_queue(), vec![ids[300]]);
        // Unbonding an eligible KRN removes it immediately; the head of the queue is promoted.
        r.request_unbond(last + 1, &ids[17]).unwrap();
        assert!(r.waiting_queue().is_empty());
        let e: Vec<KrnId> = r.eligible_set().into_iter().map(|x| x.0).collect();
        assert_eq!(e.len(), 300);
        assert!(e.contains(&ids[300]) && !e.contains(&ids[17]));
    }

    #[test]
    fn krn_priority_keys_are_unique_so_id_never_decides_priority() {
        let (r, _, _) = qualified_registry(50);
        let keys: Vec<(u64, u64)> = r
            .qualified_in_priority_order()
            .iter()
            .map(|x| match x.state {
                KrnState::Qualified { since } => (since, x.queue_seq),
                _ => unreachable!(),
            })
            .collect();
        assert!(keys.windows(2).all(|w| w[0] < w[1]), "(since, queue_seq) strictly increasing");
    }

    #[test]
    fn krn_waiting_queue_promotes_longest_service_first() {
        // 300 incumbents, then three late KRNs qualifying at different scores. When two
        // incumbents leave, the two earliest-qualified late KRNs are promoted, in that order.
        let (mut r, ids, last) = qualified_registry(300);
        let late: Vec<KrnId> = (0..3).map(|n| reg(&mut r, last + 1, 1_000 + n)).collect();
        let s = last + 1 + 24 * H;
        let mut t = s;
        while t <= s + 72 * H + 20 {
            for (n, id) in ids.iter().enumerate() {
                r.heartbeat(t, id, &key(n as u32)).unwrap();
            }
            for (i, id) in late.iter().enumerate().rev() {
                r.heartbeat(t + 10 * (2 - i as u64) + 1, id, &key(1_000 + i as u32)).unwrap();
            }
            t += P.verification_interval;
        }
        assert_eq!(r.waiting_queue(), vec![late[2], late[1], late[0]]);
        let now = r.now();
        r.request_unbond(now, &ids[0]).unwrap();
        r.request_unbond(now, &ids[1]).unwrap();
        assert_eq!(r.waiting_queue(), vec![late[0]]);
    }

    fn chi_square(counts: &[u32], expected: f64) -> f64 {
        counts.iter().map(|&c| (c as f64 - expected).powi(2) / expected).sum()
    }

    #[test]
    fn krn_lottery_chi_square_across_set_sizes() {
        for n in [2u64, 3, 5, 64, 255, 299, 300] {
            let draws = 2_000 * n;
            let mut b = vec![0u32; n as usize];
            for i in 0..draws {
                b[select_index(&splitmix_seed(i ^ (n << 40)), n) as usize] += 1;
            }
            let df = (n - 1) as f64;
            let stat = chi_square(&b, 2_000.0);
            // Mean df, sd sqrt(2 df); 6 sd is far beyond any plausible honest deviation.
            assert!(stat < df + 6.0 * (2.0 * df).sqrt(), "n={n} chi2={stat}");
        }
        assert_eq!(select_index(&splitmix_seed(9), 1), 0);
    }

    #[test]
    fn krn_shared_reward_script_wins_in_proportion_to_ticket_count() {
        // 7 KRNs share one reward script, 3 have their own: one ticket per KRN, so the shared
        // destination wins ~70% (no per-destination bonus or penalty).
        let e: Vec<(KrnId, Vec<u8>)> = (0..10u8).map(|i| ([i; 32], if i < 7 { vec![0xaa] } else { vec![i] })).collect();
        let draws = 100_000u64;
        let shared = (0..draws)
            .filter(|&i| matches!(krn_reward_state(5_000, true, &e, &splitmix_seed(i)).unwrap().0, KrnRewardState::Eligible(ref s) if s == &vec![0xaa]))
            .count() as f64;
        let p = shared / draws as f64;
        assert!((p - 0.7).abs() < 0.01, "{p}");
    }

    #[test]
    fn krn_units_for_block_match_unit_by_unit_and_cross_bootstrap_boundary() {
        let e: Vec<(KrnId, Vec<u8>)> = (0..5u8).map(|i| ([i; 32], vec![i])).collect();
        let seed_for = |u: u64| splitmix_seed(u.wrapping_mul(31));
        let (states, entered) = krn_reward_states_for_units(1_498, 6, false, &e, &seed_for).unwrap();
        let mut flag = false;
        for (i, st) in states.iter().enumerate() {
            let (exp, f) = krn_reward_state(1_498 + i as u64, flag, &e, &seed_for(1_498 + i as u64)).unwrap();
            flag = f;
            assert_eq!(*st, exp);
        }
        assert_eq!(entered, flag);
        assert_eq!(states[..3], vec![KrnRewardState::NoneRegistered; 3][..]);
        assert!(states[3..].iter().all(|s| matches!(s, KrnRewardState::Eligible(_))));
        // Each unit draws independently: one chain block paying many blues may pay several KRNs.
        let (many, _) = krn_reward_states_for_units(10_000, 200, true, &e, &seed_for).unwrap();
        assert!(many.iter().any(|s| *s != many[0]));
        // Once latched, an empty eligible set pays the community fallback, never NoneRegistered.
        let (fb, f) = krn_reward_states_for_units(2_000, 3, true, &[], &seed_for).unwrap();
        assert_eq!(fb, vec![KrnRewardState::AllOffline; 3]);
        assert!(f);
        assert_eq!(krn_reward_states_for_units(u64::MAX, 2, true, &e, &seed_for), Err(KrnError::ScoreOverflow));
    }

    /// Mirror of `finite_emission::reward_mode` (#173) so the KRN state → fallback mapping is
    /// pinned here: no KRN ever eligible → developer keeps 10%; latched but none eligible →
    /// 8% community; eligible → 8% to the single winner. Amount arithmetic is owned by the
    /// reward-accounting workstream, not this module.
    #[test]
    fn krn_fallback_paths_match_finite_emission_modes() {
        #[derive(Debug, PartialEq)]
        enum Mode {
            Bootstrap,
            StandardKrn,
            StandardCommunity,
        }
        fn mode(unit: u64, st: &KrnRewardState) -> Mode {
            if unit <= BOOTSTRAP_UNITS {
                return Mode::Bootstrap;
            }
            match st {
                KrnRewardState::NoneRegistered => Mode::Bootstrap,
                KrnRewardState::AllOffline => Mode::StandardCommunity,
                KrnRewardState::Eligible(_) => Mode::StandardKrn,
            }
        }
        let e = [([1u8; 32], vec![1])];
        let cases = [
            (1_500, false, &e[..], Mode::Bootstrap),
            (1_500, true, &e[..], Mode::Bootstrap),
            (1_501, false, &[][..], Mode::Bootstrap),
            (1_501, false, &e[..], Mode::StandardKrn),
            (1_501, true, &[][..], Mode::StandardCommunity),
        ];
        for (unit, entered, el, want) in cases {
            let (st, _) = krn_reward_state(unit, entered, el, &[7; 32]).unwrap();
            assert_eq!(mode(unit, &st), want, "unit {unit} entered {entered}");
        }
    }

    #[test]
    fn krn_collateral_outpoint_and_service_key_reuse_is_rejected_until_release() {
        let mut r = KrnRegistry::new(P);
        let id = reg(&mut r, 0, 1);
        r.request_unbond(5, &id).unwrap();
        // While unbonding, neither the outpoint nor the service key can back a new position.
        assert_eq!(r.register(6, &op(1), KRN_COLLATERAL_KAZMI, key(7), vec![]), Err(KrnError::DuplicateId));
        assert_eq!(r.register(6, &op(2), KRN_COLLATERAL_KAZMI, key(1), vec![]), Err(KrnError::DuplicateServiceKey));
        r.advance(5 + P.unbonding).unwrap();
        // After release the service key is free but the outpoint id stays burned.
        assert_eq!(r.register(5 + P.unbonding, &op(1), KRN_COLLATERAL_KAZMI, key(7), vec![]), Err(KrnError::DuplicateId));
        assert!(r.register(5 + P.unbonding, &op(2), KRN_COLLATERAL_KAZMI, key(1), vec![]).is_ok());
        // A KRN cannot heartbeat with another KRN's key.
        let other = reg(&mut r, 5 + P.unbonding, 3);
        r.advance(5 + P.unbonding + P.activation).unwrap();
        assert_eq!(r.heartbeat(5 + P.unbonding + P.activation, &other, &key(1)), Err(KrnError::ServiceKeyMismatch));
        r.check_invariants().unwrap();
    }

    #[test]
    fn krn_every_state_rejects_or_accepts_each_event_as_specified() {
        // Drive one KRN into each state and apply each event kind; check the transition table.
        let mut base = KrnRegistry::new(P);
        let id = reg(&mut base, 0, 1);
        let at = |r: &KrnRegistry| r.now();
        let mut states: Vec<(&str, KrnRegistry)> = vec![("activating", base.clone())];
        let mut q = base.clone();
        q.advance(24 * H).unwrap();
        states.push(("qualifying-none", q.clone()));
        let mut qs = q.clone();
        qs.heartbeat(24 * H, &id, &key(1)).unwrap();
        states.push(("qualifying-streak", qs));
        let (qd, _) = run_cadence(P.verification_interval, 24 * H + 72 * H);
        states.push(("qualified", qd));
        let mut ab = base.clone();
        ab.advance(48 * H).unwrap();
        states.push(("abandoned", ab));
        let mut ub = base.clone();
        ub.request_unbond(1, &id).unwrap();
        states.push(("unbonding", ub.clone()));
        let mut rel = ub;
        rel.advance(1 + P.unbonding).unwrap();
        states.push(("released", rel));
        for (name, reg0) in states {
            let t = at(&reg0) + 1;
            let mut hb = reg0.clone();
            let hb_res = hb.heartbeat(t, &id, &key(1));
            let mut un = reg0.clone();
            let un_res = un.request_unbond(t, &id);
            let (want_hb, want_un) = match name {
                "activating" => (Ok(()), Ok(())), // concurrent activation and uptime (2026-12-11)
                "unbonding" | "released" => (Err(KrnError::NotBonded), Err(KrnError::NotBonded)),
                _ => (Ok(()), Ok(())),
            };
            assert_eq!(hb_res, want_hb, "{name} heartbeat");
            assert_eq!(un_res, want_un, "{name} unbond");
            if hb_res.is_err() {
                let mut adv = reg0.clone();
                adv.advance(t).unwrap();
                assert_eq!(hb, adv, "{name}: rejected heartbeat must not change state");
            }
            hb.check_invariants().unwrap();
            un.check_invariants().unwrap();
            assert!(un.get(&id).unwrap().collateral == KRN_COLLATERAL_KAZMI);
        }
    }

    #[test]
    fn krn_settling_block_uses_one_draw_at_highest_unit() {
        let e: Vec<(KrnId, Vec<u8>)> = (0..5u8).map(|i| ([i; 32], vec![i])).collect();
        let seed = splitmix_seed(77);
        // Block settling units 1,499..=1,502 (unordered): one state, evaluated at 1,502.
        let got = krn_reward_state_for_settling_block(&[1_501, 1_499, 1_502, 1_500], false, &e, &seed).unwrap();
        assert_eq!(got, krn_reward_state(1_502, false, &e, &seed).unwrap());
        assert!(matches!(got.0, KrnRewardState::Eligible(_)) && got.1);
        // Entirely within bootstrap: no KRN, no latch.
        assert_eq!(
            krn_reward_state_for_settling_block(&[1_400, 1_500], false, &e, &seed).unwrap(),
            (KrnRewardState::NoneRegistered, false)
        );
        // At most one KRN-or-community destination per chain block, whatever the mergeset size.
        let units: Vec<u64> = (5_000..5_000 + 19).collect();
        let (st, _) = krn_reward_state_for_settling_block(&units, true, &[], &seed).unwrap();
        assert_eq!(st, KrnRewardState::AllOffline);
        assert_eq!(krn_reward_state_for_settling_block(&[], true, &e, &seed), Err(KrnError::NoPaidUnits));
    }

    // ---- Dual-clock grace (isolated owner direction 2026-12-11) ----

    /// Blocks at `rate` x 5 BPS: DAA advances `5 * rate` per wall second, PMT 1,000 ms.
    fn clock_at(wall_s: u64, rate: u64, base_daa: u64, base_wall_s: u64) -> Clock {
        Clock { daa: base_daa + (wall_s - base_wall_s) * DAA_PER_SECOND_5BPS * rate, pmt_ms: wall_s * 1_000 }
    }

    #[test]
    fn krn_pmt_grace_survives_hashrate_surge() {
        // Activate at nominal rate, then blocks arrive 4x faster. Heartbeats every 30 wall
        // minutes are 36,000 DAA apart (2x the DAA-equivalent grace) but only 30 PMT minutes.
        let mut r = KrnRegistry::new(P);
        let id = reg(&mut r, 0, 1);
        let act_wall = 24 * 3_600;
        let mut w = act_wall;
        let start = clock_at(w, 4, 24 * H, act_wall);
        while r.get(&id).map(|x| !matches!(x.state, KrnState::Qualified { .. })).unwrap() {
            let c = clock_at(w, 4, 24 * H, act_wall);
            r.heartbeat_at(c, &id, &key(1)).unwrap();
            assert_eq!(
                state(&r, &id),
                if c.daa >= start.daa + P.qualification {
                    KrnState::Qualified { since: start.daa + P.qualification }
                } else {
                    KrnState::Qualifying { streak_start: Some(start.daa) }
                },
                "the streak never restarts"
            );
            w += 1_800;
        }
        // 72 h of DAA at 4x is 18 wall hours: DAA timing for qualification is unchanged.
        assert!(w - act_wall <= 18 * 3_600 + 1_800);
    }

    #[test]
    fn krn_dual_clock_grace_survives_slow_chain_until_both_gaps_exceed() {
        // Blocks at 1/4 rate: a 61-minute PMT silence is only 4,575 DAA, so grace holds until DAA also exceeds one hour.
        let mut r = KrnRegistry::new(P);
        let id = reg(&mut r, 0, 1);
        let c0 = Clock { daa: 24 * H, pmt_ms: 10_000_000 };
        r.heartbeat_at(c0, &id, &key(1)).unwrap();
        r.advance_at(Clock { daa: c0.daa + 4_500, pmt_ms: c0.pmt_ms + P.grace_pmt_ms }).unwrap();
        assert_eq!(state(&r, &id), KrnState::Qualifying { streak_start: Some(c0.daa) }, "exactly grace: kept");
        r.advance_at(Clock { daa: c0.daa + 4_575, pmt_ms: c0.pmt_ms + P.grace_pmt_ms + 1 }).unwrap();
        assert_eq!(state(&r, &id), KrnState::Qualifying { streak_start: Some(c0.daa) }, "PMT alone cannot lapse");
        r.advance_at(Clock { daa: c0.daa + P.grace, pmt_ms: c0.pmt_ms + P.grace_pmt_ms + 1 }).unwrap();
        assert_eq!(state(&r, &id), KrnState::Qualifying { streak_start: Some(c0.daa) }, "DAA exactly at grace: kept");
        r.advance_at(Clock { daa: c0.daa + P.grace + 1, pmt_ms: c0.pmt_ms + P.grace_pmt_ms + 1 }).unwrap();
        assert_eq!(state(&r, &id), KrnState::Qualifying { streak_start: None }, "both clocks past grace: lapse");
    }

    #[test]
    fn krn_pmt_regression_is_clamped_not_rejected() {
        // Consensus PMT can dip (a high sample leaves the window). The grace clock is the
        // running maximum: the block is accepted, the heartbeat counts, and the dip neither
        // extends nor shortens grace.
        let mut r = KrnRegistry::new(P);
        let id = reg(&mut r, 0, 1);
        r.heartbeat_at(Clock { daa: 24 * H, pmt_ms: 5_000_000 }, &id, &key(1)).unwrap();
        r.heartbeat_at(Clock { daa: 24 * H + 10, pmt_ms: 4_935_000 }, &id, &key(1)).unwrap();
        assert_eq!(r.now_pmt(), 5_000_000);
        assert_eq!(r.get(&id).unwrap().last_heartbeat_pmt, Some(5_000_000), "dip does not move grace back");
        // Lapse requires the clamped heartbeat PMT and the DAA score both past grace.
        r.advance_at(Clock { daa: 24 * H + 20, pmt_ms: 5_000_000 + P.grace_pmt_ms }).unwrap();
        assert_eq!(state(&r, &id), KrnState::Qualifying { streak_start: Some(24 * H) });
        // Another dip below the clamp changes nothing.
        r.advance_at(Clock { daa: 24 * H + 30, pmt_ms: 1 }).unwrap();
        assert_eq!(state(&r, &id), KrnState::Qualifying { streak_start: Some(24 * H) });
        r.advance_at(Clock { daa: 24 * H + 10 + P.grace + 1, pmt_ms: 5_000_000 + P.grace_pmt_ms + 1 }).unwrap();
        assert_eq!(state(&r, &id), KrnState::Qualifying { streak_start: None });
        r.check_invariants().unwrap();
    }

    #[test]
    fn krn_pmt_stall_keeps_grace_but_daa_abandonment_still_runs() {
        // PMT frozen while DAA advances 30 days:
        // a qualified KRN that stopped heartbeating stays qualified (grace never elapses in
        // PMT). This is the documented cost of requiring PMT as well as DAA under a timestamp-controlling
        // majority. A KRN that never heartbeated is still abandoned on the DAA clock.
        let mut r = KrnRegistry::new(P);
        let a = reg(&mut r, 0, 1);
        let b = reg(&mut r, 0, 2);
        let mut t = 24 * H;
        while t <= 24 * H + 72 * H {
            r.heartbeat_at(Clock::nominal(t), &a, &key(1)).unwrap();
            t += P.verification_interval;
        }
        let frozen = r.now_pmt();
        r.advance_at(Clock { daa: t + 30 * 24 * H, pmt_ms: frozen }).unwrap();
        assert!(matches!(state(&r, &a), KrnState::Qualified { .. }));
        assert_eq!(state(&r, &b), KrnState::Abandoned);
        // As soon as PMT moves past grace, the stale KRN lapses and (DAA) abandonment follows.
        r.advance_at(Clock { daa: t + 30 * 24 * H + 1, pmt_ms: frozen + P.grace_pmt_ms + 1 }).unwrap();
        assert_eq!(state(&r, &a), KrnState::Abandoned);
    }

    #[test]
    fn krn_pmt_reorg_and_restart_restore_grace_clock() {
        // Fork with two branches that disagree only in PMT: the restored fork state plus
        // branch B equals a fresh replay of B, including the clamped PMT clock.
        let mut base = KrnRegistry::new(P);
        let id = reg(&mut base, 0, 1);
        base.heartbeat_at(Clock { daa: 24 * H, pmt_ms: 90_000_000 }, &id, &key(1)).unwrap();
        let fork = base.encode();
        let branch = |pmt_step: u64| {
            let mut r = KrnRegistry::decode(P, &fork).unwrap();
            for i in 1..=4u64 {
                r.advance_at(Clock { daa: 24 * H + i * 5_000, pmt_ms: 90_000_000 + i * pmt_step }).unwrap();
            }
            r
        };
        let a = branch(1_000_000); // 4,000 s of PMT: lapse
        let b = branch(800_000); // 3,200 s of PMT: still within grace
        assert_eq!(state(&a, &id), KrnState::Qualifying { streak_start: None });
        assert_eq!(state(&b, &id), KrnState::Qualifying { streak_start: Some(24 * H) });
        let restarted = KrnRegistry::decode(P, &b.encode()).unwrap();
        assert_eq!(restarted, b);
        assert_eq!(restarted.now_pmt(), 90_000_000 + 4 * 800_000);
    }

    #[test]
    fn krn_pmt_grace_end_state_independent_of_step_granularity() {
        // Random DAA/PMT block clocks; applying every block or only blocks with events gives
        // the same end state, and nominal clocks reproduce the DAA-only API exactly.
        for seed in 1..=20u64 {
            let mut rng = Rng(seed * 31 + 7);
            let blocks = random_blocks(seed * 17, 10, 300);
            let mut pmt = 0u64;
            let mut clocks = Vec::new();
            let mut last_daa = 0;
            for (t, _) in &blocks {
                let dd = *t - last_daa;
                last_daa = *t;
                // PMT advances by a random multiple of the nominal step (0x..4x).
                pmt += dd * 200 * rng.below(5) / 2 + rng.below(1_000);
                clocks.push(Clock { daa: *t, pmt_ms: pmt });
            }
            let mut fine = KrnRegistry::new(P);
            let mut coarse = KrnRegistry::new(P);
            for ((_, evs), c) in blocks.iter().zip(&clocks) {
                fine.apply_block_at(*c, evs).unwrap();
                if !evs.is_empty() {
                    coarse.apply_block_at(*c, evs).unwrap();
                }
                fine.check_invariants().unwrap();
            }
            let end = *clocks.last().unwrap();
            coarse.advance_at(end).unwrap();
            let strip = |r: &KrnRegistry| r.records().map(|x| (x.id, x.state, x.last_heartbeat, x.queue_seq)).collect::<Vec<_>>();
            assert_eq!(strip(&fine), strip(&coarse), "seed {seed}");
            let mut nominal = KrnRegistry::new(P);
            for (t, evs) in &blocks {
                nominal.apply_block_at(Clock::nominal(*t), evs).unwrap();
            }
            assert_eq!(nominal, replay(&blocks));
        }
    }

    trait MinMax {
        fn minmax(self) -> (u32, u32);
    }
    impl<'a, I: Iterator<Item = &'a u32>> MinMax for I {
        fn minmax(self) -> (u32, u32) {
            self.fold((u32::MAX, 0), |(lo, hi), &c| (lo.min(c), hi.max(c)))
        }
    }
}
