pub mod block_depth;
pub mod coinbase;
pub mod difficulty;
pub mod emission_candidate;
pub mod finite_emission;
pub mod ghostdag;
pub mod incremental_issuance_state;
#[cfg(test)]
mod issuance_checkpoint_model;
pub mod issuance_commitment_rule;
// Experimental KRN reference model (#177/#182) and its settling-block bridge. Compiled for
// tests only so CI exercises them; nothing in a shipped build references them.
// Also compiled for the `krn-demo` operator demonstration binary (never a shipped build).
#[cfg(any(test, feature = "krn-demo"))]
#[allow(dead_code)] // reference model: parts of its API (e.g. error variants) are only used by tools/krn-model
pub(crate) mod krn;
#[cfg(any(test, feature = "krn-demo"))]
#[cfg_attr(not(test), allow(dead_code))]
pub(crate) mod krn_integration;
pub mod parents_builder;
pub mod past_median_time;
pub mod pruning;
pub mod pruning_proof;
pub mod reachability;
pub mod relations;
pub mod reward_accounting;
// M-7 reference model (#176), test-only.
#[cfg(test)]
mod reward_slot_ownership;
pub mod shielded;
pub mod shielded_diag;
pub(crate) mod shielded_import;
pub mod sync;
pub mod transaction_validator;
pub mod traversal_manager;
pub(crate) mod utils;
pub mod window;
