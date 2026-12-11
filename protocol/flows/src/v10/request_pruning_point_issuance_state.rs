//! Owner decision H-2 V2 (isolated Simnet experiment): server side of the
//! pruning-point issuance-state transfer. Replies with this node's locally
//! derived issuance state of the requested block, or an empty payload when it
//! holds none (rule off, unknown block, or pruned). The requester authenticates
//! whatever it receives; nothing here is trusted by it.

use crate::{flow_context::FlowContext, flow_trait::Flow};
use kaspa_core::debug;
use kaspa_hashes::Hash;
use kaspa_p2p_lib::{
    IncomingRoute, Router,
    common::ProtocolError,
    dequeue, make_message,
    pb::{PruningPointIssuanceStateMessage, kaspad_message::Payload},
};
use std::sync::Arc;

pub struct RequestPruningPointIssuanceStateFlow {
    ctx: FlowContext,
    router: Arc<Router>,
    incoming_route: IncomingRoute,
}

#[async_trait::async_trait]
impl Flow for RequestPruningPointIssuanceStateFlow {
    fn router(&self) -> Option<Arc<Router>> {
        Some(self.router.clone())
    }

    async fn start(&mut self) -> Result<(), ProtocolError> {
        loop {
            let requested: Hash = dequeue!(self.incoming_route, Payload::RequestPruningPointIssuanceState)?.try_into()?;
            let session = self.ctx.consensus().session().await;
            #[allow(unused_mut)]
            let mut state = session.spawn_blocking(move |c| c.get_simnet_issuance_v2_state(requested)).await.unwrap_or_default();
            #[cfg(feature = "h2-simnet-issuance-v2-experiment")]
            forge_for_test(&mut state);
            debug!("Sending H-2 V2 issuance state for {} ({} bytes)", requested, state.len());
            self.router.enqueue(make_message!(Payload::PruningPointIssuanceState, PruningPointIssuanceStateMessage { state })).await?;
        }
    }
}

impl RequestPruningPointIssuanceStateFlow {
    pub fn new(ctx: FlowContext, router: Arc<Router>, incoming_route: IncomingRoute) -> Self {
        Self { ctx, router, incoming_route }
    }
}

/// Test-only dishonest syncer (daemon tests): when set, every served state is
/// altered by `FORGE_MODE` before sending. Compiled only with the experiment feature.
#[cfg(feature = "h2-simnet-issuance-v2-experiment")]
pub static FORGE_MODE: std::sync::atomic::AtomicU8 = std::sync::atomic::AtomicU8::new(0);

#[cfg(feature = "h2-simnet-issuance-v2-experiment")]
pub const FORGE_NONE: u8 = 0;
/// Flip one bit of the history root (bincode offset 72): decodable, conserving and
/// within the schedule bound, so only the PoW-bound commitment can catch it.
#[cfg(feature = "h2-simnet-issuance-v2-experiment")]
pub const FORGE_FLIP: u8 = 1;
/// Claim to hold no state.
#[cfg(feature = "h2-simnet-issuance-v2-experiment")]
pub const FORGE_WITHHOLD: u8 = 2;
/// Append trailing garbage.
#[cfg(feature = "h2-simnet-issuance-v2-experiment")]
pub const FORGE_TRAILING: u8 = 3;

#[cfg(feature = "h2-simnet-issuance-v2-experiment")]
fn forge_for_test(state: &mut Vec<u8>) {
    match FORGE_MODE.load(std::sync::atomic::Ordering::SeqCst) {
        FORGE_FLIP if state.len() > 72 => state[72] ^= 1,
        FORGE_WITHHOLD => state.clear(),
        FORGE_TRAILING => state.push(0),
        _ => {}
    }
}
