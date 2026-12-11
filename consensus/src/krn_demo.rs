//! KRN operator demonstration on a private, in-process Simnet (feature `krn-demo`).
//!
//! TEST ONLY. NOT A NETWORK NODE. NOT ACTIVATED ANYWHERE.
//!
//! The demo runs the real consensus engine (GHOSTDAG, block validation, coinbase validation,
//! UTXO set) on a private copy of Simnet with the gated finite emission, the M-7 ordinal reward
//! rule and the test-only KRN bridge switched on, so an operator can register a KRN, watch it
//! activate and qualify, earn rewards that are real coinbase outputs checked by consensus, and
//! unbond. Shipped binaries are never built with this feature, and no shipped network parameter
//! changes.
//!
//! What is real: block validation, the 90/10 then 90/8/2 split, the 1,500-unit Bootstrap, one
//! KRN draw per settling block, KCF fallback, exact issuance against the 29B schedule.
//! What is a stand-in, because the owner has not decided it yet: the KRN transaction format
//! (R1), so registration, heartbeat and unbond are carried as block metadata; collateral is
//! declared at exactly 30,000 KCADE but not locked by a script; the lottery seed (K-7 / E1); the
//! KRN id hash. Durations are configurable so the lifecycle fits in minutes; the `approved`
//! profile uses the approved hours.

use crate::{
    consensus::test_consensus::TestConsensus,
    model::stores::ghostdag::GhostdagStoreReader,
    processes::{
        emission_candidate::cumulative_kazmi,
        krn::{self, Clock, KrnEvent, KrnParams, KrnState, Outpoint},
        krn_integration::{self, ChainKrnState, KrnChainStates, placeholder_seed},
        reward_accounting::mergeset_blue_slots,
        window::WindowManager,
    },
};
use kaspa_consensus_core::{
    BlockHashSet,
    api::ConsensusApi,
    coinbase::MinerData,
    config::{
        Config, ConfigBuilder,
        params::{FiniteEmissionParams, RewardSlotRule, SIMNET_PARAMS},
    },
    tx::{ScriptPublicKey, ScriptVec},
};
use kaspa_hashes::Hash;
use std::{
    collections::{BTreeMap, HashMap},
    fmt::Write as _,
    sync::{Arc, RwLock},
    thread::JoinHandle,
};

const MS_PER_HOUR: u64 = 3_600_000;
const BOOTSTRAP_UNITS: u64 = krn::BOOTSTRAP_UNITS;

/// Demo durations, in simulated hours, and the simulated block rate.
#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DemoConfig {
    /// Simulated blocks per hour. Block timestamps are spaced `3600 / blocks_per_hour` seconds
    /// apart. Must be at least 240 so the past-median-time clock (Simnet samples one timestamp
    /// every 100 blocks over a 27-sample window, so it sits about 1,350 blocks behind the tip)
    /// moves in steps well below the 1 h grace. At 240 that lag is about 5.6 simulated hours; on
    /// a real 10 BPS network it is about 2 minutes.
    pub blocks_per_hour: u64,
    pub activation_hours: u64,
    pub uptime_hours: u64,
    pub grace_hours: u64,
    pub abandonment_hours: u64,
    pub unbonding_hours: u64,
    pub heartbeat_minutes: u64,
}

impl DemoConfig {
    /// Approved durations (owner decisions 2026-12-11): 24 h activation and 72 h uptime running
    /// concurrently, 1 h grace, 24 h abandonment, 7 days unbonding, heartbeat every 30 minutes.
    pub fn approved() -> Self {
        Self {
            blocks_per_hour: 240,
            activation_hours: 24,
            uptime_hours: 72,
            grace_hours: 1,
            abandonment_hours: 24,
            unbonding_hours: 168,
            heartbeat_minutes: 30,
        }
    }

    /// Shortened durations for a walk-through in a few minutes. Same rules, smaller numbers.
    pub fn quick() -> Self {
        Self { activation_hours: 2, uptime_hours: 6, abandonment_hours: 3, unbonding_hours: 4, ..Self::approved() }
    }

    pub fn validate(&self) -> Result<(), String> {
        if self.blocks_per_hour < 240 || self.blocks_per_hour > 3_600 {
            return Err("blocks_per_hour must be between 240 and 3600".into());
        }
        if self.uptime_hours == 0 || self.activation_hours == 0 || self.grace_hours == 0 {
            return Err("activation, uptime and grace must be at least 1 hour".into());
        }
        if self.heartbeat_minutes == 0 || self.heartbeat_minutes > self.grace_hours * 60 {
            return Err("heartbeat_minutes must be between 1 and the grace period".into());
        }
        Ok(())
    }

    fn hours(&self, h: u64) -> u64 {
        h * self.blocks_per_hour
    }

    fn krn_params(&self) -> KrnParams {
        KrnParams {
            activation: self.hours(self.activation_hours),
            qualification: self.hours(self.uptime_hours),
            verification_interval: (self.blocks_per_hour * self.heartbeat_minutes / 60).max(1),
            grace: self.hours(self.grace_hours),
            grace_pmt_ms: self.grace_hours * MS_PER_HOUR,
            abandonment: self.hours(self.abandonment_hours),
            unbonding: self.hours(self.unbonding_hours),
        }
    }

    fn ms_per_block(&self) -> u64 {
        MS_PER_HOUR / self.blocks_per_hour
    }
}

/// One operator-controlled KRN.
#[derive(Clone, Debug)]
struct DemoKrn {
    name: String,
    index: u8,
    heartbeating: bool,
    registered_at_block: u64,
}

impl DemoKrn {
    fn outpoint(&self) -> Outpoint {
        Outpoint { transaction_id: [self.index; 32], index: 0 }
    }
    fn id(&self) -> krn::KrnId {
        krn::krn_id(&self.outpoint())
    }
    fn service_key(&self) -> [u8; 32] {
        [self.index; 32]
    }
    fn reward_script_bytes(&self) -> Vec<u8> {
        let mut bytes = vec![0xa0u8; 34];
        bytes[0] = 0x20;
        bytes[1] = self.index;
        bytes
    }
    fn reward_script(&self) -> ScriptPublicKey {
        ScriptPublicKey::new(krn_integration::KRN_REWARD_SCRIPT_VERSION, ScriptVec::from_slice(&self.reward_script_bytes()))
    }
}

/// The private in-process Simnet with the KRN bridge attached.
pub struct KrnDemo {
    config: DemoConfig,
    tc: TestConsensus,
    workers: Vec<JoinHandle<()>>,
    developer: ScriptPublicKey,
    community: ScriptPublicKey,
    miner: ScriptPublicKey,
    states: Arc<RwLock<KrnChainStates>>,
    krns: BTreeMap<String, DemoKrn>,
    pending: Vec<KrnEvent>,
    carried: HashMap<Hash, Vec<KrnEvent>>,
    tip: Hash,
    blocks: u64,
    genesis_ms: u64,
    last_results: Vec<String>,
}

fn script(tag: u8, byte: u8) -> ScriptPublicKey {
    let mut bytes = vec![byte; 34];
    bytes[0] = 0x20;
    bytes[1] = tag;
    ScriptPublicKey::new(0, ScriptVec::from_slice(&bytes))
}

/// Minimal executor: the demo drives one consensus future at a time from a plain thread.
fn block_on<F: std::future::Future>(future: F) -> F::Output {
    struct Unpark(std::thread::Thread);
    impl std::task::Wake for Unpark {
        fn wake(self: Arc<Self>) {
            self.0.unpark();
        }
    }
    let waker = Arc::new(Unpark(std::thread::current())).into();
    let mut context = std::task::Context::from_waker(&waker);
    let mut future = std::pin::pin!(future);
    loop {
        if let std::task::Poll::Ready(value) = future.as_mut().poll(&mut context) {
            return value;
        }
        std::thread::park();
    }
}

fn kcade(kazmi: u128) -> String {
    format!("{}.{:08}", kazmi / 100_000_000, kazmi % 100_000_000)
}

impl KrnDemo {
    pub fn new(config: DemoConfig) -> Result<Self, String> {
        config.validate()?;
        // A per-process developer destination keys the bridge provider (see krn_integration).
        let tag = (std::process::id() % 200) as u8 + 20;
        let developer = script(tag, 0xd0);
        let community = script(tag, 0xc0);
        let states = Arc::new(RwLock::new(KrnChainStates::default()));
        krn_integration::register_provider(developer.clone(), krn_integration::provider(states.clone()));
        let built: Config = ConfigBuilder::new(SIMNET_PARAMS.clone())
            .edit_consensus_params(|params| {
                params.finite_emission = FiniteEmissionParams {
                    activation_daa_score: Some(0),
                    developer_destination: Some(developer.clone()),
                    community_destination: Some(community.clone()),
                    slot_rule: RewardSlotRule::MergesetBlueOrdinal { base_blue_score: 0 },
                };
            })
            .build();
        let tc = TestConsensus::new(&built);
        let workers = tc.init();
        let genesis = tc.params().genesis.hash;
        let genesis_ms = tc.params().genesis.timestamp;
        states.write().unwrap().insert(genesis, ChainKrnState::initial(config.krn_params()));
        Ok(Self {
            config,
            tc,
            workers,
            developer,
            community,
            miner: script(tag, 0x51),
            states,
            krns: BTreeMap::new(),
            pending: vec![],
            carried: HashMap::new(),
            tip: genesis,
            blocks: 0,
            genesis_ms,
            last_results: vec![],
        })
    }

    pub fn shutdown(self) {
        self.tc.shutdown(self.workers);
    }

    fn hours_now(&self) -> f64 {
        self.blocks as f64 / self.config.blocks_per_hour as f64
    }

    /// Mine one block on the tip carrying the pending events plus due heartbeats.
    fn mine_block(&mut self) -> Result<(), String> {
        let n = self.blocks + 1;
        let cadence = (self.config.blocks_per_hour * self.config.heartbeat_minutes / 60).max(1);
        let mut events = std::mem::take(&mut self.pending);
        if n.is_multiple_of(cadence) {
            for k in self.krns.values().filter(|k| k.heartbeating && k.registered_at_block < n) {
                events.push(KrnEvent::Heartbeat { id: k.id(), service_key: k.service_key() });
            }
        }
        let mut data = vec![];
        data.extend_from_slice(&n.to_le_bytes());
        let miner_data = MinerData::new(self.miner.clone(), data);
        let mut block = self.tc.build_utxo_valid_block_with_parents(Hash::from_u64_word(n), vec![self.tip], miner_data, vec![]);
        block.header.timestamp = self.genesis_ms + n * self.config.ms_per_block();
        block.header.finalize();
        let block = block.to_immutable();
        let hash = block.hash();
        let daa = block.header.daa_score;
        block_on(self.tc.validate_and_insert_block(block).virtual_state_task)
            .map_err(|e| format!("consensus rejected block {n}: {e}"))?;

        // Bridge: state after this block = selected parent's state advanced to this block's
        // clock with the events of its mergeset applied (the draw already used the parent).
        let gd = self.tc.ghostdag_store().get_data(hash).unwrap();
        let pmt_ms = self.tc.window_manager().calc_past_median_time_for_known_hash(hash).unwrap();
        let slots = mergeset_blue_slots(0, &gd, &BlockHashSet::default()).map_err(|e| format!("{e:?}"))?;
        let settled_unit = slots.iter().map(|s| s.unit).max().unwrap_or(0);
        let accepted: Vec<KrnEvent> = gd
            .mergeset_blues
            .iter()
            .chain(gd.mergeset_reds.iter())
            .flat_map(|b| self.carried.get(b).cloned().unwrap_or_default())
            .collect();
        let parent = self.states.read().unwrap().get(&gd.selected_parent).cloned().ok_or("missing parent KRN state")?;
        let (_reward, state, results) = parent
            .child(settled_unit, &placeholder_seed(&gd.selected_parent), Clock { daa, pmt_ms }, &accepted)
            .map_err(|e| format!("KRN model refused block {n}: {e:?}"))?;
        for (event, result) in accepted.iter().zip(results) {
            if let (KrnEvent::Register { .. } | KrnEvent::Unbond { .. }, Err(e)) = (event, &result) {
                self.last_results.push(format!("block {n}: event refused: {e:?}"));
            }
        }
        self.states.write().unwrap().insert(hash, state);
        self.carried.insert(hash, events);
        self.tip = hash;
        self.blocks = n;
        Ok(())
    }

    /// Run the chain forward by `hours` of simulated time.
    pub fn run_hours(&mut self, hours: f64) -> Result<String, String> {
        let target = self.blocks + (hours * self.config.blocks_per_hour as f64).round() as u64;
        while self.blocks < target {
            self.mine_block()?;
        }
        let mut out = format!("Ran to hour {:.2} (block {}).\n", self.hours_now(), self.blocks);
        for line in self.last_results.drain(..) {
            let _ = writeln!(out, "  {line}");
        }
        Ok(out)
    }

    pub fn register(&mut self, name: &str) -> Result<String, String> {
        if self.krns.contains_key(name) {
            return Err(format!("{name} is already registered"));
        }
        let index = u8::try_from(self.krns.len() + 1).map_err(|_| "too many KRNs for the demo")?;
        let k = DemoKrn { name: name.to_string(), index, heartbeating: true, registered_at_block: self.blocks + 1 };
        self.pending.push(KrnEvent::Register {
            outpoint: k.outpoint(),
            collateral: krn::KRN_COLLATERAL_KAZMI,
            service_key: k.service_key(),
            reward_script: k.reward_script_bytes(),
        });
        let out = format!(
            "Registered {name}: collateral 30,000 KCADE declared (demo: not script-locked, format R1 undecided), \
             heartbeats on every {} minutes. It is carried by the next block and accepted by the one after.\n",
            self.config.heartbeat_minutes
        );
        self.krns.insert(name.to_string(), k);
        Ok(out)
    }

    /// Mine in quarter-hour steps until `done` holds or `max_hours` pass. Returns the run log
    /// and the simulated hours it took, or `None` if the condition never held.
    fn run_until(&mut self, max_hours: f64, done: impl Fn(&Self) -> bool) -> Result<(String, Option<f64>), String> {
        let start = self.hours_now();
        let mut out = String::new();
        while !done(self) {
            if self.hours_now() - start >= max_hours {
                return Ok((out, None));
            }
            // Keep the events (accepted, refused) and drop the per-step progress lines.
            for line in self.run_hours(0.25)?.lines().filter(|l| !l.starts_with("Ran to hour")) {
                out.push_str(line);
                out.push('\n');
            }
        }
        let _ = writeln!(out, "Ran to hour {:.2} (block {}).", self.hours_now(), self.blocks);
        Ok((out, Some(self.hours_now() - start)))
    }

    fn krn_state(&self, name: &str) -> Option<KrnState> {
        let id = self.krns.get(name)?.id();
        self.state().registry.get(&id).map(|e| e.state)
    }

    fn is_qualified(&self, name: &str) -> bool {
        matches!(self.krn_state(name), Some(KrnState::Qualified { .. }))
    }

    pub fn set_heartbeat(&mut self, name: &str, on: bool) -> Result<String, String> {
        let k = self.krns.get_mut(name).ok_or_else(|| format!("unknown KRN {name}"))?;
        k.heartbeating = on;
        Ok(format!("{name}: heartbeats {}.\n", if on { "on" } else { "off (simulates the node going offline)" }))
    }

    pub fn unbond(&mut self, name: &str) -> Result<String, String> {
        let k = self.krns.get(name).ok_or_else(|| format!("unknown KRN {name}"))?;
        self.pending.push(KrnEvent::Unbond { id: k.id() });
        Ok(format!(
            "{name}: unbond requested. Rewards stop once accepted; the collateral is released after {} hours.\n",
            self.config.unbonding_hours
        ))
    }

    fn state(&self) -> ChainKrnState {
        self.states.read().unwrap().get(&self.tip).cloned().expect("tip state")
    }

    fn describe(&self, k: &DemoKrn, state: &ChainKrnState) -> String {
        let per_hour = self.config.blocks_per_hour;
        let h = |daa: u64| daa as f64 / per_hour as f64;
        let Some(record) = state.registry.get(&k.id()) else {
            return "registration pending (carried by the next block)".into();
        };
        let eligible = state.registry.eligible_set().iter().any(|(id, _)| *id == k.id());
        match record.state {
            KrnState::Activating { until, streak_start } => format!(
                "activating until hour {:.2}; uptime streak {}",
                h(until),
                streak_start.map_or("not started".into(), |s| format!("since hour {:.2}", h(s)))
            ),
            KrnState::Qualifying { streak_start } => format!(
                "activated; qualifying, uptime streak {}",
                streak_start.map_or("not started (waiting for a heartbeat)".into(), |s| format!("since hour {:.2}", h(s)))
            ),
            KrnState::Qualified { since } => {
                format!(
                    "QUALIFIED since hour {:.2}; {}",
                    h(since),
                    if eligible { "eligible for the lottery" } else { "waiting (300 cap)" }
                )
            }
            KrnState::Abandoned => "abandoned (offline too long); a heartbeat restarts qualification".into(),
            KrnState::Unbonding { release_at } => format!("unbonding; collateral released at hour {:.2}", h(release_at)),
            KrnState::Released => "released; collateral returned".into(),
        }
    }

    /// Operator status: chain, reward phase, every KRN and the reward balances in the UTXO set.
    pub fn status(&self) -> String {
        let state = self.state();
        let sink = self.tc.get_sink();
        let blue_score = self.tc.ghostdag_store().get_blue_score(sink).unwrap();
        let unit = blue_score.saturating_sub(1);
        let phase = if unit <= BOOTSTRAP_UNITS {
            format!("Bootstrap (units 1..=1,500 pay 90% miner / 10% developer), unit {unit}")
        } else if state.standard_mode_entered {
            format!("Standard (90% miner / 8% KRN or KCF / 2% developer), unit {unit}")
        } else {
            format!("Bootstrap continues: no KRN has qualified yet, unit {unit}")
        };
        let balances = self.balances();
        let mut out = String::new();
        let pmt_hours = self
            .tc
            .window_manager()
            .calc_past_median_time_for_known_hash(sink)
            .map_or(0.0, |pmt| pmt.saturating_sub(self.genesis_ms) as f64 / MS_PER_HOUR as f64);
        let _ = writeln!(
            out,
            "Hour {:.2}, block {}, {phase}. Consensus clock (past median time, used for the grace): hour {pmt_hours:.2}.",
            self.hours_now(),
            self.blocks
        );
        let _ = writeln!(out, "Eligible KRNs: {}.", state.registry.eligible_set().len());
        for k in self.krns.values() {
            let earned = balances.get(&k.reward_script()).copied().unwrap_or(0);
            let _ = writeln!(
                out,
                "  {}: {}; heartbeats {}; rewards {} KCADE",
                k.name,
                self.describe(k, &state),
                if k.heartbeating { "on" } else { "off" },
                kcade(earned)
            );
        }
        let total: u128 = balances.values().sum();
        let expected = cumulative_kazmi(unit) as u128;
        let _ = writeln!(
            out,
            "Issued {} KCADE: miner {}, developer {}, KRNs {}, KCF {}. Schedule check: {}.",
            kcade(total),
            kcade(balances.get(&self.miner).copied().unwrap_or(0)),
            kcade(balances.get(&self.developer).copied().unwrap_or(0)),
            kcade(self.krns.values().map(|k| balances.get(&k.reward_script()).copied().unwrap_or(0)).sum()),
            kcade(balances.get(&self.community).copied().unwrap_or(0)),
            if total == expected {
                "exact match with the 29B schedule".to_string()
            } else {
                format!("MISMATCH, expected {}", kcade(expected))
            }
        );
        out
    }

    fn balances(&self) -> HashMap<ScriptPublicKey, u128> {
        let mut by_script = HashMap::<ScriptPublicKey, u128>::new();
        for (_, entry) in self.tc.get_virtual_utxos(None, usize::MAX, false) {
            *by_script.entry(entry.script_public_key.clone()).or_default() += entry.amount as u128;
        }
        by_script
    }

    /// Integrity check the operator can run: issuance equals the schedule and KRN balances are
    /// paid only by consensus-validated coinbases.
    pub fn verify(&self) -> Result<String, String> {
        let unit = self.tc.ghostdag_store().get_blue_score(self.tc.get_sink()).unwrap().saturating_sub(1);
        let total: u128 = self.balances().values().sum();
        if total != cumulative_kazmi(unit) as u128 {
            return Err(format!("issued {} but the schedule prefix is {}", kcade(total), kcade(cumulative_kazmi(unit) as u128)));
        }
        Ok(format!("OK: {} KCADE issued through unit {unit}, exactly the 29B schedule prefix.\n", kcade(total)))
    }

    /// The scripted lifecycle: register, activate, qualify, earn, go offline, recover, unbond.
    pub fn walkthrough(&mut self) -> Result<String, String> {
        let c = self.config.clone();
        let mut out = String::new();
        let mut step = |demo: &Self, title: &str, text: String| {
            let _ = writeln!(out, "== {title}");
            out.push_str(&text);
            out.push_str(&demo.status());
            out.push('\n');
        };
        let text = self.run_hours(1.0)?;
        step(self, "1. Mine the first hour", text);
        let text = self.register("alpha")? + &self.register("beta")?;
        step(self, "2. Register two KRNs (alpha, beta); both start heartbeating", text);
        let text = self.run_hours(c.activation_hours as f64 / 2.0)?;
        step(self, "3. Halfway through activation: uptime already counts (concurrent)", text);
        // Uptime counts from the first heartbeat, so qualification lands one heartbeat interval
        // after the uptime requirement; allow two more hours before calling it a failure.
        let rest = c.uptime_hours.max(c.activation_hours) as f64 - c.activation_hours as f64 / 2.0;
        let (mut text, took) =
            self.run_until(rest + 2.0 + c.heartbeat_minutes as f64 / 60.0, |d| d.is_qualified("alpha") && d.is_qualified("beta"))?;
        match took {
            Some(h) => {
                let _ = writeln!(text, "Both qualified {h:.2} simulated hours after step 3.");
            }
            None => return Err(format!("the KRNs did not qualify on schedule\n{text}{}", self.status())),
        }
        step(self, "4. Uptime requirement met: both qualify", text);
        let to_standard = (BOOTSTRAP_UNITS + 2).saturating_sub(self.blocks) as f64 / c.blocks_per_hour as f64;
        let text = self.run_hours(to_standard + 2.0)?;
        step(self, "5. Standard Mode: after unit 1,500 and the first qualified KRN, one KRN draw per block", text);
        // The grace is measured on the consensus clock (past median time), which trails the block
        // timestamps. In this compressed demo it trails by hours; see the operator guide.
        let mut text = self.set_heartbeat("beta", false)?;
        let (run, took) = self.run_until(c.grace_hours as f64 + 12.0, |d| !d.is_qualified("beta"))?;
        text.push_str(&run);
        match took {
            Some(h) => {
                let _ = writeln!(
                    text,
                    "beta lost eligibility {h:.2} simulated hours after going offline: the {}-hour grace counts on the \
                     consensus clock (past median time), which trails block time in this compressed demo.",
                    c.grace_hours
                );
            }
            None => return Err(format!("beta stayed eligible while offline\n{text}{}", self.status())),
        }
        step(self, "6. beta goes offline longer than the grace: it loses eligibility", text);
        let text = self.set_heartbeat("beta", true)? + &self.run_hours(1.0)?;
        step(self, "7. beta comes back: its uptime count restarts", text);
        let text = self.unbond("alpha")? + &self.run_hours(1.0)?;
        step(self, "8. alpha unbonds: no KRN is eligible, so the 8% goes to the KCF", text);
        let text = self.run_hours(c.unbonding_hours as f64)?;
        step(self, "9. Unbonding period over: alpha's collateral is released", text);
        let _ = writeln!(out, "== 10. Integrity");
        out.push_str(&self.verify()?);
        Ok(out)
    }

    /// Execute one operator command line. Returns `None` for `quit`.
    pub fn command(&mut self, line: &str) -> Option<Result<String, String>> {
        let words: Vec<&str> = line.split_whitespace().collect();
        let arg = |i: usize| words.get(i).copied().ok_or_else(|| "missing argument; type help".to_string());
        Some(match words.first().copied() {
            None => Ok(String::new()),
            Some("quit" | "exit") => return None,
            Some("help") => Ok(HELP.to_string()),
            Some("status") => Ok(self.status()),
            Some("verify") => self.verify(),
            Some("walkthrough") => self.walkthrough(),
            Some("register") => arg(1).and_then(|n| self.register(n)),
            Some("unbond") => arg(1).and_then(|n| self.unbond(n)),
            Some("offline") => arg(1).and_then(|n| self.set_heartbeat(n, false)),
            Some("online") => arg(1).and_then(|n| self.set_heartbeat(n, true)),
            Some("run") => {
                arg(1).and_then(|h| h.parse::<f64>().map_err(|_| "run takes a number of hours".to_string())).and_then(|h| {
                    if !(0.0..=10_000.0).contains(&h) {
                        return Err("hours must be between 0 and 10000".into());
                    }
                    self.run_hours(h)
                })
            }
            Some(other) => Err(format!("unknown command {other}; type help")),
        })
    }
}

pub const HELP: &str = "\
Commands (simulated time; nothing leaves this process):
  register NAME   register a KRN with 30,000 KCADE collateral and heartbeats on
  run HOURS       mine blocks for HOURS of simulated time (decimals allowed)
  status          chain, reward phase, each KRN's state and rewards, issuance check
  offline NAME    stop NAME's heartbeats (node offline)
  online NAME     resume NAME's heartbeats
  unbond NAME     request unbonding; collateral is released after the unbonding period
  verify          check issuance against the 29B schedule
  walkthrough     run the whole lifecycle with explanations
  help, quit
";

#[cfg(test)]
mod tests {
    use super::*;

    /// The scripted walkthrough on the quick profile covers every lifecycle step on the real
    /// consensus engine and ends with exact issuance.
    #[test]
    fn krn_demo_walkthrough_covers_the_lifecycle() {
        let mut demo = KrnDemo::new(DemoConfig::quick()).unwrap();
        let log = demo.walkthrough().unwrap();
        let state = demo.state();
        let alpha = demo.krns["alpha"].id();
        let beta = demo.krns["beta"].id();
        assert_eq!(state.registry.get(&alpha).unwrap().state, KrnState::Released, "{log}");
        assert!(
            matches!(
                state.registry.get(&beta).unwrap().state,
                KrnState::Qualifying { streak_start: Some(_) } | KrnState::Qualified { .. }
            ),
            "{log}"
        );
        assert!(
            log.contains("== 6.") && log[log.find("== 6.").unwrap()..].contains("beta: activated; qualifying"),
            "beta lapsed\n{log}"
        );
        assert!(balances_of(&demo, &demo.community) > 0, "the KCF received the 8 % while no KRN was eligible\n{log}");
        let balances = demo.balances();
        for k in demo.krns.values() {
            assert!(balances.get(&k.reward_script()).copied().unwrap_or(0) > 0, "{} earned rewards\n{log}", k.name);
        }
        assert!(log.contains("QUALIFIED"), "{log}");
        assert!(log.contains("exactly the 29B schedule prefix"), "{log}");
        assert!(state.standard_mode_entered);
        demo.shutdown();
    }

    fn balances_of(demo: &KrnDemo, spk: &ScriptPublicKey) -> u128 {
        demo.balances().get(spk).copied().unwrap_or(0)
    }

    #[test]
    fn krn_demo_config_validation() {
        assert!(DemoConfig::approved().validate().is_ok());
        assert_eq!(DemoConfig::approved().krn_params().qualification, 72 * 240);
        assert_eq!(DemoConfig::approved().krn_params().grace_pmt_ms, MS_PER_HOUR);
        assert!(DemoConfig { blocks_per_hour: 20, ..DemoConfig::quick() }.validate().is_err());
        assert!(DemoConfig { heartbeat_minutes: 90, ..DemoConfig::quick() }.validate().is_err());
    }
}
