//! Experimental KRN registration and control-message wire contract.
//!
//! This file is intentionally not linked into consensus. It fixes a proposed canonical
//! transcript for review; transaction validation, UTXO locking, and signature verification
//! must be implemented at the consensus boundary before network use.
use std::convert::TryInto;

pub const VERSION: u8 = 1;
pub const COLLATERAL_KAZMI: u64 = 30_000 * 100_000_000;
const REGISTER: u8 = 1;
const HEARTBEAT: u8 = 2;
const UNBOND: u8 = 3;
const DOMAIN: &[u8] = b"KASCADE/KRN-CONTROL/v1\0";

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Registration {
    pub bond_txid: [u8; 32],
    pub bond_index: u32,
    pub service_key: [u8; 32],
    pub reward_script_version: u16,
    pub reward_script: Vec<u8>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Error {
    Truncated, TrailingBytes, WrongVersion, WrongKind, EmptyServiceKey,
    EmptyRewardScript, RewardScriptTooLong, WrongCollateral,
}

impl Registration {
    /// Canonical wire bytes: version, kind, bond txid, LE index, service key,
    /// LE script version, LE script length, script. No optional or ignored fields.
    pub fn encode(&self) -> Result<Vec<u8>, Error> {
        if self.service_key == [0; 32] { return Err(Error::EmptyServiceKey); }
        if self.reward_script.is_empty() { return Err(Error::EmptyRewardScript); }
        let len: u16 = self.reward_script.len().try_into().map_err(|_| Error::RewardScriptTooLong)?;
        let mut out = Vec::with_capacity(74 + self.reward_script.len());
        out.extend_from_slice(&[VERSION, REGISTER]);
        out.extend_from_slice(&self.bond_txid);
        out.extend_from_slice(&self.bond_index.to_le_bytes());
        out.extend_from_slice(&self.service_key);
        out.extend_from_slice(&self.reward_script_version.to_le_bytes());
        out.extend_from_slice(&len.to_le_bytes());
        out.extend_from_slice(&self.reward_script);
        Ok(out)
    }

    pub fn decode(bytes: &[u8]) -> Result<Self, Error> {
        if bytes.len() < 74 { return Err(Error::Truncated); }
        if bytes[0] != VERSION { return Err(Error::WrongVersion); }
        if bytes[1] != REGISTER { return Err(Error::WrongKind); }
        let len = u16::from_le_bytes(bytes[72..74].try_into().unwrap()) as usize;
        if bytes.len() < 74 + len { return Err(Error::Truncated); }
        if bytes.len() > 74 + len { return Err(Error::TrailingBytes); }
        let value = Self {
            bond_txid: bytes[2..34].try_into().unwrap(),
            bond_index: u32::from_le_bytes(bytes[34..38].try_into().unwrap()),
            service_key: bytes[38..70].try_into().unwrap(),
            reward_script_version: u16::from_le_bytes(bytes[70..72].try_into().unwrap()),
            reward_script: bytes[74..].to_vec(),
        };
        value.encode()?;
        Ok(value)
    }

    /// The UTXO amount must be checked by consensus, not trusted from the payload.
    pub fn check_bond_amount(utxo_amount: u64) -> Result<(), Error> {
        if utxo_amount == COLLATERAL_KAZMI { Ok(()) } else { Err(Error::WrongCollateral) }
    }
}

/// Proposed signed transcript. The caller must verify the signature against the registered
/// service key and the referenced chain/genesis; merely constructing it proves nothing.
pub fn control_transcript(genesis_hash: &[u8; 32], kind: u8, bond_txid: &[u8; 32],
                          bond_index: u32, sequence: u64, daa: u64) -> Result<Vec<u8>, Error> {
    if kind != HEARTBEAT && kind != UNBOND { return Err(Error::WrongKind); }
    let mut out = Vec::with_capacity(DOMAIN.len() + 32 + 1 + 32 + 4 + 8 + 8);
    out.extend_from_slice(DOMAIN);
    out.extend_from_slice(genesis_hash);
    out.push(kind);
    out.extend_from_slice(bond_txid);
    out.extend_from_slice(&bond_index.to_le_bytes());
    out.extend_from_slice(&sequence.to_le_bytes());
    out.extend_from_slice(&daa.to_le_bytes());
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    fn sample() -> Registration {
        Registration { bond_txid: [3;32], bond_index: 7, service_key: [9;32],
                       reward_script_version: 0x4b01, reward_script: vec![0x51,0x20,0x01] }
    }
    #[test]
    fn registration_is_canonical() {
        let r = sample();
        let b = r.encode().unwrap();
        assert_eq!(b.len(), 77);
        assert_eq!(Registration::decode(&b), Ok(r));
        assert_eq!(Registration::decode(&b[..76]), Err(Error::Truncated));
        let mut extra=b.clone(); extra.push(0);
        assert_eq!(Registration::decode(&extra), Err(Error::TrailingBytes));
        let mut future=b.clone(); future[0]=2;
        assert_eq!(Registration::decode(&future), Err(Error::WrongVersion));
        let mut zero=sample(); zero.service_key=[0;32];
        assert_eq!(zero.encode(), Err(Error::EmptyServiceKey));
        assert_eq!(Registration::check_bond_amount(COLLATERAL_KAZMI), Ok(()));
        assert_eq!(Registration::check_bond_amount(COLLATERAL_KAZMI-1), Err(Error::WrongCollateral));
    }
    #[test]
    fn control_messages_separate_chain_kind_and_sequence() {
        let h=control_transcript(&[1;32], HEARTBEAT, &[3;32], 7, 4, 10).unwrap();
        assert_ne!(h, control_transcript(&[2;32], HEARTBEAT, &[3;32], 7, 4, 10).unwrap());
        assert_ne!(h, control_transcript(&[1;32], UNBOND, &[3;32], 7, 4, 10).unwrap());
        assert_ne!(h, control_transcript(&[1;32], HEARTBEAT, &[3;32], 7, 5, 10).unwrap());
        assert_eq!(control_transcript(&[1;32], 9, &[3;32], 7, 4, 10), Err(Error::WrongKind));
    }
}
