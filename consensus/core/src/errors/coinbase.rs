use thiserror::Error;

#[derive(Error, Debug, Clone)]
pub enum CoinbaseError {
    #[error("coinbase payload length is {0} while the minimum allowed length is {1}")]
    PayloadLenBelowMin(usize, usize),

    #[error("coinbase payload length is {0} while the maximum allowed length is {1}")]
    PayloadLenAboveMax(usize, usize),

    #[error("coinbase payload script public key length is {0} while the maximum allowed length is {1}")]
    PayloadScriptPublicKeyLenAboveMax(usize, u8),

    #[error(
        "coinbase payload length is {0} bytes but it needs to be at least {1} bytes long in order to accommodate the script public key"
    )]
    PayloadCantContainScriptPublicKey(usize, usize),

    #[error("the finite-emission reward split needs a {0} destination but none is configured")]
    FiniteEmissionDestinationMissing(&'static str),

    #[error("the finite-emission schedule cannot settle {0} carried by legacy dev-fee accrual")]
    FiniteEmissionLegacyAccrualCarried(u64),

    #[error("mergeset of {0} blues is larger than the block's blue score {1}")]
    RewardOrdinalUnderflow(usize, u64),

    #[error("reward data missing for mergeset block {0}")]
    RewardDataMissing(kaspa_hashes::Hash),

    #[error("reward accounting overflow")]
    RewardAccountingOverflow,

    #[error("KRN reward state is unavailable for the settling block's selected parent {0}")]
    KrnStateUnavailable(kaspa_hashes::Hash),
}

pub type CoinbaseResult<T> = std::result::Result<T, CoinbaseError>;
