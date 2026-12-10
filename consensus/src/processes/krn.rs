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
//! * K-6: all durations are DAA-score counts at the 5 BPS target. This timing is
//!   **experimental**; drift under hashrate changes must be measured before approval.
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
    /// Registration-maturity window before qualification may start (24 h).
    pub activation: u64,
    /// Continuous verified service required to qualify (72 h).
    pub qualification: u64,
    /// Expected heartbeat cadence (~30 min). Informational: the model does not enforce spacing.
    pub verification_interval: u64,
    /// Maximum gap since the last successful verification before qualification restarts (1 h).
    pub grace: u64,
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
            abandonment: 24 * HOUR,
            unbonding: 7 * 24 * HOUR,
        }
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
    /// Registered; qualification may begin at `until`.
    Activating { until: u64 },
    /// Activated; `streak_start` is the first heartbeat of the current continuous streak.
    Qualifying { streak_start: Option<u64> },
    /// Completed 72 h continuous qualification at `since` and has not lapsed since.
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
    /// Last successful heartbeat.
    pub last_heartbeat: Option<u64>,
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
    NotActivated,
    NotBonded,
    /// Selection input is not strictly ascending by id (duplicate ticket or non-canonical order).
    NonCanonicalEligibleSet,
    TooManyEligible,
    EmptyEligibleSet,
}

/// Deterministic KRN registry driven by events in non-decreasing DAA order.
#[derive(Clone, Debug)]
pub struct KrnRegistry {
    params: KrnParams,
    now: u64,
    next_queue_seq: u64,
    records: BTreeMap<KrnId, KrnRecord>,
}

impl KrnRegistry {
    pub fn new(params: KrnParams) -> Self {
        Self { params, now: 0, next_queue_seq: 0, records: BTreeMap::new() }
    }

    pub fn now(&self) -> u64 {
        self.now
    }

    pub fn get(&self, id: &KrnId) -> Option<&KrnRecord> {
        self.records.get(id)
    }

    pub fn records(&self) -> impl Iterator<Item = &KrnRecord> {
        self.records.values()
    }

    /// Advance the clock to `daa`, applying every due timeout at its exact deadline.
    pub fn advance(&mut self, daa: u64) -> Result<(), KrnError> {
        if daa < self.now {
            return Err(KrnError::OutOfOrder { now: self.now, event: daa });
        }
        let p = self.params;
        for r in self.records.values_mut() {
            Self::advance_record(&p, r, daa);
        }
        self.now = daa;
        Ok(())
    }

    fn advance_record(p: &KrnParams, r: &mut KrnRecord, daa: u64) {
        loop {
            match r.state {
                KrnState::Activating { until } if until <= daa => {
                    r.state = KrnState::Qualifying { streak_start: None };
                    r.activated_at = Some(until);
                }
                KrnState::Qualifying { streak_start: Some(start) } => {
                    // Lapse: gap since the last heartbeat exceeds grace. Ties go to the lapse.
                    let lapse = r.last_heartbeat.expect("streak implies heartbeat") + p.grace + 1;
                    let qualified = start + p.qualification;
                    if lapse <= daa && lapse <= qualified {
                        r.state = KrnState::Qualifying { streak_start: None };
                    } else if qualified <= daa {
                        r.state = KrnState::Qualified { since: qualified };
                    } else {
                        return;
                    }
                }
                KrnState::Qualifying { streak_start: None } => {
                    let seen = r.last_seen().expect("activated");
                    if seen + p.abandonment <= daa {
                        r.state = KrnState::Abandoned;
                    } else {
                        return;
                    }
                }
                KrnState::Qualified { .. } => {
                    let lapse = r.last_heartbeat.expect("qualified implies heartbeat") + p.grace + 1;
                    if lapse <= daa {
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

    /// Register a KRN bonded by `outpoint` with exactly [`KRN_COLLATERAL_KAZMI`].
    pub fn register(
        &mut self,
        daa: u64,
        outpoint: &Outpoint,
        collateral: u64,
        service_key: [u8; 32],
        reward_script: Vec<u8>,
    ) -> Result<KrnId, KrnError> {
        self.advance(daa)?;
        if collateral != KRN_COLLATERAL_KAZMI {
            return Err(KrnError::CollateralMismatch { expected: KRN_COLLATERAL_KAZMI, got: collateral });
        }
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
                state: KrnState::Activating { until: daa + self.params.activation },
                last_heartbeat: None,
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
        self.advance(daa)?;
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
            KrnState::Activating { .. } => return Err(KrnError::NotActivated),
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
        if new_seq {
            self.next_queue_seq += 1;
        }
        Ok(())
    }

    /// Start unbonding. No minimum commitment (K-3). Collateral is never reduced.
    pub fn request_unbond(&mut self, daa: u64, id: &KrnId) -> Result<(), KrnError> {
        self.advance(daa)?;
        let unbonding = self.params.unbonding;
        let r = self.records.get_mut(id).ok_or(KrnError::UnknownKrn)?;
        match r.state {
            KrnState::Unbonding { .. } | KrnState::Released => Err(KrnError::NotBonded),
            _ => {
                r.state = KrnState::Unbonding { release_at: daa + unbonding };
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
        e.sort_by(|a, b| a.0.cmp(&b.0));
        e
    }

    /// Qualified KRNs beyond the cap, in promotion order.
    pub fn waiting_queue(&self) -> Vec<KrnId> {
        self.qualified_in_priority_order().into_iter().skip(MAX_ELIGIBLE_KRNS).map(|r| r.id).collect()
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
        assert_eq!(state(&r, &id), KrnState::Activating { until: 100 + 24 * H });
        // Heartbeats before activation completes are rejected (24 h precedes qualification).
        assert_eq!(r.heartbeat(100 + 24 * H - 1, &id, &key(1)), Err(KrnError::NotActivated));
        let start = 100 + 24 * H;
        r.advance(start).unwrap();
        assert_eq!(state(&r, &id), KrnState::Qualifying { streak_start: None });
        beat(&mut r, &id, 1, start, start + 72 * H - 1);
        assert_eq!(state(&r, &id), KrnState::Qualifying { streak_start: Some(start) });
        r.advance(start + 72 * H).unwrap();
        assert_eq!(state(&r, &id), KrnState::Qualified { since: start + 72 * H });
        assert_eq!(r.eligible_set(), vec![(id, vec![1])]);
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

    trait MinMax {
        fn minmax(self) -> (u32, u32);
    }
    impl<'a, I: Iterator<Item = &'a u32>> MinMax for I {
        fn minmax(self) -> (u32, u32) {
            self.fold((u32::MAX, 0), |(lo, hi), &c| (lo.min(c), hi.max(c)))
        }
    }
}
