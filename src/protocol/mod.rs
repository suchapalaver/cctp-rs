// SPDX-FileCopyrightText: 2025 Semiotic AI, Inc.
// SPDX-FileCopyrightText: 2026 Joseph Livesey <jlivesey@gmail.com>
//
// SPDX-License-Identifier: Apache-2.0
//! CCTP protocol types and definitions
//!
//! This module contains core protocol-level types used in Circle's Cross-Chain
//! Transfer Protocol (CCTP), including domain identifiers, attestation responses,
//! and v2-specific types like finality thresholds and message formats.

#[cfg(test)]
mod amount_fee_properties;
mod attestation;
mod domain_id;
mod fees;
mod finality;
mod message;
#[cfg(test)]
mod message_parser_properties;

pub use attestation::{
    AttestationBytes, AttestationResponse, AttestationStatus, V2AttestationResponse, V2Message,
};
pub(crate) use attestation::{AttestationState, V2Attestation};
pub use domain_id::{DomainId, InvalidDomainId};
pub use fees::{
    FastTransferAllowance, FeeBps, ForwardingBurnPlan, ForwardingFee, ForwardingFeeLevel,
    ForwardingTransferFee, InvalidIrisTimestamp, IrisTimestamp, TransferFee,
};
pub use finality::{FinalityThreshold, InvalidFinalityThreshold};
pub use message::{
    BurnMessageV2, MessageHeader, ParseMessageError, ParsedV2Message, ParsedV2MessageSummary,
};

#[cfg(test)]
pub(crate) fn enum_strategy<T>() -> proptest::sample::Select<T>
where
    T: strum::IntoEnumIterator + Clone + std::fmt::Debug + 'static,
{
    proptest::sample::select(T::iter().collect::<Vec<_>>())
}
