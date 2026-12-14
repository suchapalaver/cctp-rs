// SPDX-FileCopyrightText: 2025 Semiotic AI, Inc.
// SPDX-FileCopyrightText: 2026 Joseph Livesey <jlivesey@gmail.com>
//
// SPDX-License-Identifier: Apache-2.0
//! CCTP v2 contract bindings
//!
//! These bindings expose Fast Transfer and programmable hooks. Check
//! [`crate::CctpV2::supports_cctp_v2`] for bridge support on each chain.
//! The parser also recognizes [`crate::DomainId`] values outside the bridge.

mod message_transmitter_v2;
mod token_messenger_v2;

pub use message_transmitter_v2::{MessageTransmitterV2, MessageTransmitterV2Contract};
pub use token_messenger_v2::{TokenMessengerV2, TokenMessengerV2Contract};
