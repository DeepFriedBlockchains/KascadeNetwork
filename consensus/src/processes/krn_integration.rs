//! Test-only bridge from the experimental KRN reference model ([`super::krn`]) to the gated
//! ordinal coinbase builder.
//!
//! # ISOLATED, TEST-ONLY, NOT ACTIVATED
//!
//! This module is compiled only for tests (`#[cfg(test)]` in `processes/mod.rs`). Nothing in a
//! shipped build references it, no network attaches a KRN provider, and the ordinal coinbase
//! builder that consults one runs only behind the disabled finite-emission gate.
//!
//! # Integration contract (proposal, see `docs/development/KRN_NODE_INTEGRATION_2026-12-11.md`)
//!
//! For a settling chain block `C` with selected parent `P`:
//!
//! 1. The reward state of `C` is drawn from the KRN state **after `P`**: `P`'s registry
//!    snapshot, `P`'s Standard Mode flag and entropy taken from `P`. One draw per settling
//!    block, at the highest reward unit `C` settles (owner direction 2026-12-11: one eligible
//!    KRN winner per qualifying reward block; the per-block vs per-unit reading is still an
//!    owner decision).
//! 2. The KRN state after `C` is then: the flag returned by that draw, and `P`'s registry
//!    advanced to `C`'s clock (DAA score, past median time) with the KRN events `C` accepts
//!    (those carried by the blocks of `C`'s mergeset, as with transaction acceptance) applied
//!    in canonical order. Nothing `C` accepts influences `C`'s own draw.
//!
//! The state after a block is a function of its selected chain alone, so reorganizations need
//! no undo log: a block's state is recomputed from its selected parent's.
//!
//! PLACEHOLDERS (not decided, no security claim): the lottery seed is the selected parent's
//! hash (K-7 / E1); KRN reward scripts are version-0 scripts (registration format R1);
//! KRN events are supplied by the caller instead of being parsed from transactions.

use super::{
    coinbase::{KrnSettlingContext, KrnStateProvider},
    finite_emission, krn,
};
use kaspa_consensus_core::{
    config::params::FiniteEmissionParams,
    errors::coinbase::{CoinbaseError, CoinbaseResult},
    tx::{ScriptPublicKey, ScriptVec},
};
use kaspa_hashes::Hash;
use std::{
    collections::HashMap,
    sync::{Arc, Mutex, RwLock},
};

/// Script version of KRN reward scripts in this bridge. PLACEHOLDER: the registration payload
/// format (R1) is undecided and must carry the script version itself.
pub const KRN_REWARD_SCRIPT_VERSION: u16 = 0;

/// Convert the model's reward state into the coinbase builder's.
pub fn to_coinbase_state(state: &krn::KrnRewardState) -> finite_emission::KrnRewardState {
    match state {
        krn::KrnRewardState::NoneRegistered => finite_emission::KrnRewardState::NoneRegistered,
        krn::KrnRewardState::AllOffline => finite_emission::KrnRewardState::AllOffline,
        krn::KrnRewardState::Eligible(script) => {
            finite_emission::KrnRewardState::Eligible(ScriptPublicKey::new(KRN_REWARD_SCRIPT_VERSION, ScriptVec::from_slice(script)))
        }
    }
}

/// Lottery seed of a settling block. PLACEHOLDER (K-7 / E1 undecided): the selected parent's
/// hash. A miner can grind this; grinding and withholding resistance are not addressed here.
pub fn placeholder_seed(selected_parent: &Hash) -> [u8; 32] {
    selected_parent.as_bytes()
}

/// KRN consensus state after one chain block.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ChainKrnState {
    pub registry: krn::KrnRegistry,
    pub standard_mode_entered: bool,
}

impl ChainKrnState {
    /// State at the activation base (genesis in tests): empty registry, Standard Mode not entered.
    pub fn initial(params: krn::KrnParams) -> Self {
        Self { registry: krn::KrnRegistry::new(params), standard_mode_entered: false }
    }

    /// Reward state of a child block that settles up to `settled_unit`, drawn from this state.
    pub fn draw(&self, settled_unit: u64, seed: &[u8; 32]) -> Result<(krn::KrnRewardState, bool), krn::KrnError> {
        krn::krn_reward_state(settled_unit, self.standard_mode_entered, &self.registry.eligible_set(), seed)
    }

    /// State after a child block: draw first (with this state), then apply the events the child
    /// accepts.
    /// Returns the child's reward state, the child's state and the per-event results.
    #[allow(clippy::type_complexity)]
    pub fn child(
        &self,
        settled_unit: u64,
        seed: &[u8; 32],
        clock: krn::Clock,
        events: &[krn::KrnEvent],
    ) -> Result<(krn::KrnRewardState, ChainKrnState, Vec<Result<(), krn::KrnError>>), krn::KrnError> {
        let (reward, standard_mode_entered) = self.draw(settled_unit, seed)?;
        let mut registry = self.registry.clone();
        let results = registry.apply_block_at(clock, events)?;
        registry.check_invariants()?;
        Ok((reward, ChainKrnState { registry, standard_mode_entered }, results))
    }
}

/// KRN state after every block a test has processed, keyed by block hash (all branches).
#[derive(Default)]
pub struct KrnChainStates {
    states: HashMap<Hash, ChainKrnState>,
}

impl KrnChainStates {
    pub fn insert(&mut self, block: Hash, state: ChainKrnState) {
        self.states.insert(block, state);
    }

    pub fn get(&self, block: &Hash) -> Option<&ChainKrnState> {
        self.states.get(block)
    }

    /// Reward state of a settling block. Fails closed when the selected parent's state is
    /// unknown or the model rejects its input.
    pub fn settling_state(&self, context: &KrnSettlingContext) -> CoinbaseResult<finite_emission::KrnRewardState> {
        let unavailable = || CoinbaseError::KrnStateUnavailable(context.selected_parent);
        let parent = self.states.get(&context.selected_parent).ok_or_else(unavailable)?;
        let (state, _) = parent.draw(context.settled_unit, &placeholder_seed(&context.selected_parent)).map_err(|_| unavailable())?;
        Ok(to_coinbase_state(&state))
    }
}

/// Provider for the coinbase builder backed by shared per-block states.
pub fn provider(states: Arc<RwLock<KrnChainStates>>) -> KrnStateProvider {
    Arc::new(move |context: &KrnSettlingContext| states.read().expect("KRN state lock").settling_state(context))
}

type Registration = (ScriptPublicKey, KrnStateProvider);

/// Providers registered by tests, keyed by the (test-only, unique) developer destination of
/// their finite-emission configuration. `ConsensusServices` attaches the matching provider when
/// it builds the coinbase manager. Test builds only.
static PROVIDERS: Mutex<Vec<Registration>> = Mutex::new(Vec::new());

/// Register `provider` for every consensus built with `developer_destination`.
pub fn register_provider(developer_destination: ScriptPublicKey, provider: KrnStateProvider) {
    let mut providers = PROVIDERS.lock().expect("provider registry lock");
    providers.retain(|(destination, _)| *destination != developer_destination);
    providers.push((developer_destination, provider));
}

/// The provider registered for this configuration, if any. Inactive configurations never get one.
pub fn registered_provider(params: &FiniteEmissionParams) -> Option<KrnStateProvider> {
    params.activation_daa_score?;
    let developer = params.developer_destination.as_ref()?;
    let providers = PROVIDERS.lock().expect("provider registry lock");
    providers.iter().find(|(destination, _)| destination == developer).map(|(_, provider)| provider.clone())
}

#[cfg(test)]
mod tests {
    use super::*;
    use kaspa_consensus_core::config::params::RewardSlotRule;

    fn params() -> krn::KrnParams {
        krn::KrnParams {
            activation: 2,
            qualification: 4,
            verification_interval: 1,
            grace: 2,
            grace_pmt_ms: 10_000,
            abandonment: 20,
            unbonding: 5,
        }
    }

    fn register(n: u8) -> krn::KrnEvent {
        krn::KrnEvent::Register {
            outpoint: krn::Outpoint { transaction_id: [n; 32], index: 0 },
            collateral: krn::KRN_COLLATERAL_KAZMI,
            service_key: [n; 32],
            reward_script: vec![0xa0, n],
        }
    }

    fn heartbeat(n: u8) -> krn::KrnEvent {
        let id = krn::krn_id(&krn::Outpoint { transaction_id: [n; 32], index: 0 });
        krn::KrnEvent::Heartbeat { id, service_key: [n; 32] }
    }

    #[test]
    fn krn_integration_own_events_never_affect_own_draw_and_state_follows_the_chain() {
        let seed = [7u8; 32];
        let genesis = ChainKrnState::initial(params());
        // A block that registers a KRN draws from the empty parent state.
        let (reward, s1, results) = genesis.child(1_600, &seed, krn::Clock::nominal(1), &[register(1)]).unwrap();
        assert_eq!(results, vec![Ok(())]);
        assert_eq!(reward, krn::KrnRewardState::NoneRegistered, "own registration cannot win its own block");
        // Activate (2) then qualify (4) with heartbeats every block.
        let mut state = s1;
        for daa in 2..=8 {
            let events = if daa >= 3 { vec![heartbeat(1)] } else { vec![] };
            let (_, next, results) = state.child(1_600, &seed, krn::Clock::nominal(daa), &events).unwrap();
            assert!(results.iter().all(|r| r.is_ok()), "{results:?}");
            state = next;
        }
        assert_eq!(state.registry.eligible_set().len(), 1);
        let (reward, after) = state.draw(1_601, &seed).unwrap();
        assert_eq!(reward, krn::KrnRewardState::Eligible(vec![0xa0, 1]));
        assert!(after, "a Standard Mode draw latches the flag");
        // Bootstrap units pay no KRN and never latch, even with an eligible KRN (K-2).
        let unlatched = ChainKrnState { standard_mode_entered: false, ..state.clone() };
        assert_eq!(unlatched.draw(1_500, &seed).unwrap(), (krn::KrnRewardState::NoneRegistered, false));
        assert_eq!(state.draw(1_500, &seed).unwrap(), (krn::KrnRewardState::NoneRegistered, true), "an entered flag is kept");
    }

    #[test]
    fn krn_integration_provider_fails_closed_and_converts_scripts() {
        let states = Arc::new(RwLock::new(KrnChainStates::default()));
        let p = provider(states.clone());
        let parent = Hash::from_u64_word(42);
        let context = KrnSettlingContext { selected_parent: parent, settled_unit: 2_000, daa_score: 10 };
        assert!(matches!(p(&context), Err(CoinbaseError::KrnStateUnavailable(h)) if h == parent));

        let mut latched = ChainKrnState::initial(params());
        latched.standard_mode_entered = true;
        states.write().unwrap().insert(parent, latched);
        assert_eq!(p(&context).unwrap(), finite_emission::KrnRewardState::AllOffline);
        assert_eq!(
            to_coinbase_state(&krn::KrnRewardState::Eligible(vec![1, 2])),
            finite_emission::KrnRewardState::Eligible(ScriptPublicKey::new(0, ScriptVec::from_slice(&[1, 2])))
        );
    }

    #[test]
    fn krn_integration_registry_only_serves_active_matching_configurations() {
        let developer = ScriptPublicKey::new(0, ScriptVec::from_slice(&[0xd1, 0x5c, 0x01]));
        let states = Arc::new(RwLock::new(KrnChainStates::default()));
        register_provider(developer.clone(), provider(states));
        let active = FiniteEmissionParams {
            activation_daa_score: Some(0),
            developer_destination: Some(developer.clone()),
            community_destination: None,
            slot_rule: RewardSlotRule::DaaScore,
        };
        assert!(registered_provider(&active).is_some());
        assert!(registered_provider(&FiniteEmissionParams { activation_daa_score: None, ..active.clone() }).is_none());
        assert!(registered_provider(&FiniteEmissionParams::DISABLED).is_none());
        let other = ScriptPublicKey::new(0, ScriptVec::from_slice(&[0xd1, 0x5c, 0x02]));
        assert!(registered_provider(&FiniteEmissionParams { developer_destination: Some(other), ..active }).is_none());
    }
}
