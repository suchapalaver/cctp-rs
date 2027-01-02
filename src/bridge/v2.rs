// SPDX-FileCopyrightText: 2025 Semiotic AI, Inc.
// SPDX-FileCopyrightText: 2026 Joseph Livesey <jlivesey@gmail.com>
//
// SPDX-License-Identifier: Apache-2.0

use crate::error::{
    AmountError, AttestationFailureKind, CctpError, Result, V2TransferSubmissionError,
};
use crate::protocol::{
    AttestationBytes, AttestationState, FastTransferAllowance, FinalityThreshold,
    ForwardingTransferFee, TransferFee, V2Attestation,
};
use crate::{
    spans, CctpTransferAsset, CctpV2 as CctpV2Trait, CctpV2Route, DomainId, ForwardingServiceRoute,
    V2AttestationResponse,
};
use alloy_chains::NamedChain;
use alloy_network::Ethereum;
use alloy_primitives::{hex, Address, Bytes, FixedBytes, TxHash, U256};
use alloy_provider::Provider;
use async_trait::async_trait;
use bon::{bon, Builder};
use reqwest::{Client, Response};
use serde::{Deserialize, Serialize};
use std::time::Duration;
use tokio::time::sleep;
use tracing::{debug, error, info, Instrument};
use url::Url;

use super::transfer_mode::TransferMode;

mod recovery;
pub use recovery::V2BurnSelector;

/// Evidence returned by a destination mint attempt or preflight.
///
/// A returned transaction hash does not establish execution. A positive nonce
/// read does not identify the relayer or establish finalized settlement.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "status", content = "tx_hash", rename_all = "snake_case")]
pub enum MintResult {
    /// The destination RPC returned a submission hash. The transaction may
    /// still be pending or revert; execution was not checked.
    Minted(TxHash),
    /// The configured destination RPC reported the exact attested nonce as
    /// used. This result does not identify the transaction or its sender.
    AlreadyRelayed,
}

use super::bridge_trait::CctpBridge;
use super::config::{
    iris_api_url, PollingConfig, ReceiptPolling, FAST_TRANSFER_ALLOWANCE_PATH_V2, MESSAGES_PATH_V2,
    TRANSFER_FEES_PATH_V2_PREFIX,
};
use crate::contracts::erc20::Erc20Contract;
use crate::contracts::v2::{MessageTransmitterV2Contract, TokenMessengerV2Contract};

/// Circle Iris query parameter that opts a route-fee request into Forwarding
/// Service fee tiers.
const FORWARDING_SERVICE_QUERY_PARAMETER: &str = "forward";

/// CCTP v2 bridge implementation
///
/// **Use USDC for approvals and burns.** The SDK does not implement
/// [Circle's EURC transfer service](https://developers.circle.com/cctp/expanded-assets).
/// Allowance, approval, burn and transfer helpers reject known source-chain
/// EURC addresses before RPC, including when passed as raw addresses.
/// Unknown addresses remain the caller's responsibility.
///
/// This struct provides the core functionality for bridging USDC
/// across chains using Circle's Cross-Chain Transfer Protocol v2 with support
/// for source chains where Circle offers Fast Transfer, programmable hooks,
/// and expanded network coverage.
///
/// # V2 Features
///
/// - **Fast Transfer**: Earlier source attestation on eligible routes, without a destination execution guarantee
/// - **Programmable Hooks**: Execute custom logic post-transfer (swaps, lending, etc.)
/// - **Expanded Networks**: 21 v2-capable EVM chain families supported
///   (the 7 v1 chain families plus 14 v2-only families) across 21 testnet
///   networks. The protocol parser recognizes all 31 domain IDs in Circle's
///   current CCTP domain table (including non-EVM domains such as Solana,
///   Sui, Aptos, Starknet, and Stellar), but bridging requires
///   `NamedChain::supports_cctp_v2()`.
/// - **Unified Addresses**: Same contract addresses across all chains in each environment
///
/// # Examples
///
/// ```rust,no_run
/// # use cctp_rs::{CctpV2Bridge, CctpV2Route, TransferMode};
/// # use alloy_chains::NamedChain;
/// # use alloy_provider::ProviderBuilder;
/// # use alloy_primitives::{Address, U256, Bytes};
/// # async fn example() -> Result<(), Box<dyn std::error::Error>> {
/// // Route-first construction keeps source/destination chains tied to
/// // `CctpV2Route` validation.
/// let provider = ProviderBuilder::new().connect("http://localhost:8545").await?;
/// let route = CctpV2Route::new(NamedChain::Mainnet, NamedChain::Linea)?;
/// let bridge = CctpV2Bridge::from_route(route)
///     .source_provider(provider.clone())
///     .destination_provider(provider)
///     .recipient("0x742d35Cc6634C0532925a3b844Bc9e7595f8fA0d".parse()?)
///     .build();
///
/// // Fast transfer with hooks
/// let provider2 = ProviderBuilder::new().connect("http://localhost:8545").await?;
/// let fast_bridge = CctpV2Bridge::builder()
///     .source_chain(NamedChain::Mainnet)
///     .destination_chain(NamedChain::Linea)
///     .source_provider(provider2.clone())
///     .destination_provider(provider2)
///     .recipient("0x742d35Cc6634C0532925a3b844Bc9e7595f8fA0d".parse()?)
///     .transfer_mode(TransferMode::FastWithHook {
///         max_fee: U256::from(100),
///         hook_data: Bytes::from(vec![0xde, 0xad, 0xbe, 0xef]),
///     })
///     .build();
/// # Ok(())
/// # }
/// ```
///
/// # Transfer mode selection
///
/// CCTP v2 burn configurations are expressed via [`TransferMode`]:
///
/// | Mode | Finality | Hook | On-chain call |
/// |---|---|---|---|
/// | [`Standard`](TransferMode::Standard) | 2000 (finalized) | none | `depositForBurn` |
/// | [`StandardWithFee`](TransferMode::StandardWithFee) | 2000 | none | `depositForBurn` |
/// | [`Fast`](TransferMode::Fast) | 1000 (confirmed) | none | `depositForBurn` |
/// | [`StandardWithHook`](TransferMode::StandardWithHook) | 2000 | yes | `depositForBurnWithHook` |
/// | [`StandardWithFeeAndHook`](TransferMode::StandardWithFeeAndHook) | 2000 | yes | `depositForBurnWithHook` |
/// | [`StandardForwarded`](TransferMode::StandardForwarded) | 2000 | typed forwarding | `depositForBurnWithHook` |
/// | [`FastWithHook`](TransferMode::FastWithHook) | 1000 | yes | `depositForBurnWithHook` |
/// | [`FastForwarded`](TransferMode::FastForwarded) | 1000 | typed forwarding | `depositForBurnWithHook` |
///
/// Earlier versions exposed `fast_transfer`, `hook_data`, and `max_fee` as
/// independent builder fields. That shape allowed contradictory configs
/// (e.g. fast + hook) that the bridge silently resolved to standard
/// finality while still reporting fast — see [issue
/// 218](https://github.com/semiotic-ai/cctp-rs/issues/218). The enum
/// removes the precedence question by construction.
#[derive(Builder, Clone, Debug)]
pub struct CctpV2<P: Provider<Ethereum> + Clone> {
    source_provider: P,
    destination_provider: P,
    source_chain: NamedChain,
    destination_chain: NamedChain,
    recipient: Address,

    /// Selects which v2 burn variant the bridge sends. Defaults to
    /// [`TransferMode::Standard`].
    #[builder(default)]
    transfer_mode: TransferMode,

    /// Override the Iris API base URL. Primarily intended for pointing the
    /// bridge at a local mock server (e.g. `wiremock`) in tests, or at a
    /// custom Iris-compatible endpoint. When `None`, the URL is selected
    /// from the source chain's mainnet/testnet status.
    api_url_override: Option<Url>,
}

#[bon]
impl<P: Provider<Ethereum> + Clone> CctpV2<P> {
    /// Creates a CCTP v2 bridge builder from a validated route.
    ///
    /// This is the route-first alternative to [`CctpV2::builder`]. The
    /// source and destination chains are populated from [`CctpV2Route`], so
    /// route validation remains centralized in the route constructor while
    /// callers can still configure providers, recipient, transfer mode, and
    /// an optional Iris API URL override.
    #[builder(finish_fn = build)]
    pub fn from_route(
        #[builder(start_fn)] route: CctpV2Route,
        source_provider: P,
        destination_provider: P,
        recipient: Address,
        #[builder(default)] transfer_mode: TransferMode,
        api_url_override: Option<Url>,
    ) -> Self {
        Self {
            source_provider,
            destination_provider,
            source_chain: route.source_chain(),
            destination_chain: route.destination_chain(),
            recipient,
            transfer_mode,
            api_url_override,
        }
    }
}

impl<P: Provider<Ethereum> + Clone> CctpV2<P> {
    /// Returns the CCTP v2 API URL for the current environment
    pub fn api_url(&self) -> Url {
        if let Some(url) = &self.api_url_override {
            return url.clone();
        }
        iris_api_url(self.source_chain)
    }

    /// Returns the source chain
    pub fn source_chain(&self) -> &NamedChain {
        &self.source_chain
    }

    /// Returns the destination chain
    pub fn destination_chain(&self) -> &NamedChain {
        &self.destination_chain
    }

    /// Returns the destination domain id
    pub fn destination_domain_id(&self) -> Result<DomainId> {
        self.destination_chain.cctp_v2_domain_id()
    }

    /// Returns the source provider
    pub fn source_provider(&self) -> &P {
        &self.source_provider
    }

    /// Returns the destination provider
    pub fn destination_provider(&self) -> &P {
        &self.destination_provider
    }

    /// Returns the CCTP v2 token messenger contract address
    pub fn token_messenger_v2_contract(&self) -> Result<Address> {
        self.source_chain.token_messenger_v2_address()
    }

    // Asset and raw-address paths converge here before any source RPC.
    // Address lookup remains available independently of execution eligibility.
    fn token_messenger_for_token(&self, token: Address) -> Result<Address> {
        if crate::chain::addresses::known_eurc_address(self.source_chain) == Some(token) {
            return Err(CctpError::UnsupportedAssetRoute {
                asset: CctpTransferAsset::Eurc,
                source_chain: self.source_chain,
                destination_chain: self.destination_chain,
                reason: "EURC requires TokenManager approval and CrossChainTokenService".into(),
            });
        }
        self.token_messenger_v2_contract()
    }

    /// Returns the CCTP v2 message transmitter contract address
    pub fn message_transmitter_v2_contract(&self) -> Result<Address> {
        self.destination_chain.message_transmitter_v2_address()
    }

    /// Returns the recipient address
    pub fn recipient(&self) -> &Address {
        &self.recipient
    }

    /// Returns the configured transfer mode.
    pub fn transfer_mode(&self) -> &TransferMode {
        &self.transfer_mode
    }

    /// Returns whether fast transfer is enabled (derived from
    /// [`Self::transfer_mode`]).
    pub fn is_fast_transfer(&self) -> bool {
        self.transfer_mode.is_fast()
    }

    /// Returns the hook data if the configured mode carries any.
    pub fn hook_data(&self) -> Option<&Bytes> {
        self.transfer_mode.hook_data()
    }

    /// Returns the explicit transfer fee cap, or `None` for legacy standard
    /// modes that implicitly send a zero `maxFee` on-chain.
    pub fn max_fee(&self) -> Option<U256> {
        if self.transfer_mode.has_explicit_fee_cap() {
            Some(self.transfer_mode.max_fee())
        } else {
            None
        }
    }

    /// Returns the finality threshold for the configured mode.
    ///
    /// Always agrees with the `min_finality_threshold` the bridge will send
    /// on-chain — both are derived from the same [`TransferMode`].
    pub fn finality_threshold(&self) -> FinalityThreshold {
        self.transfer_mode.finality_threshold()
    }

    /// Validates that Circle offers Fast Transfer from the configured source.
    fn ensure_fast_transfer_supported(&self) -> Result<()> {
        if self.source_chain.supports_fast_transfer()? {
            Ok(())
        } else {
            Err(CctpError::FastTransferUnsupported {
                source_chain: self.source_chain,
            })
        }
    }

    /// Validates that the source deployment exposes Circle's Standard
    /// Transfer fee switch.
    fn ensure_standard_transfer_fee_switch_supported(&self) -> Result<()> {
        if self.source_chain.supports_standard_transfer_fee_switch()? {
            Ok(())
        } else {
            Err(CctpError::StandardTransferFeeSwitchUnsupported {
                source_chain: self.source_chain,
            })
        }
    }

    /// Validates source-chain capability when the configured mode is fast.
    fn validate_transfer_mode(&self) -> Result<()> {
        if self.transfer_mode.is_fast() {
            self.ensure_fast_transfer_supported()?;
        }
        if self.transfer_mode.uses_standard_transfer_fee_switch() {
            self.ensure_standard_transfer_fee_switch_supported()?;
        }
        if self.transfer_mode.is_forwarding() {
            self.forwarding_service_route()?;
        }
        Ok(())
    }

    /// Checks the SDK's route metadata for the selected asset and mode.
    ///
    /// An EURC lookup can succeed even though this bridge does not implement
    /// the separate service required to transfer EURC.
    pub fn validate_asset_route(&self, asset: CctpTransferAsset) -> Result<()> {
        self.validated_asset_route(asset).map(|_| ())
    }

    /// Returns the source-chain token address for the selected transfer asset.
    pub fn source_token_address(&self, asset: CctpTransferAsset) -> Result<Address> {
        self.validated_asset_route(asset)?
            .source_token_address(asset)
    }

    /// Returns the destination-chain token address for the selected transfer asset.
    pub fn destination_token_address(&self, asset: CctpTransferAsset) -> Result<Address> {
        self.validated_asset_route(asset)?
            .destination_token_address(asset)
    }

    /// Constructs the Iris API v2 URL for live route fee lookup.
    ///
    /// The fee API is route-aware:
    /// `/v2/burn/USDC/fees/{sourceDomainId}/{destDomainId}`.
    ///
    /// # Errors
    ///
    /// Returns `CctpError::UnsupportedChain` when either configured chain has no
    /// CCTP v2 domain, or `CctpError::InvalidUrl` if URL construction fails.
    pub fn create_transfer_fees_url(&self) -> Result<Url> {
        self.create_transfer_fees_url_for_asset(CctpTransferAsset::Usdc)
    }

    /// Constructs the Iris API v2 URL for live route fee lookup for an asset.
    ///
    /// This builds the USDC burn fee URL. Circle's non-USDC service uses
    /// a separate quote API and requires a token ID.
    ///
    /// # Errors
    ///
    /// Returns `CctpError::UnsupportedChain` when either configured chain has no
    /// CCTP v2 domain, `CctpError::UnsupportedAssetRoute` when the route is not
    /// supported for `asset`, `CctpError::TransferFeeEndpointUnavailable` when
    /// the SDK has no compatible burn fee endpoint for `asset`, or
    /// `CctpError::InvalidUrl` if URL construction fails.
    pub fn create_transfer_fees_url_for_asset(&self, asset: CctpTransferAsset) -> Result<Url> {
        let (source_domain, destination_domain) = self.transfer_fee_domain_ids()?;
        self.validate_asset_route(asset)?;
        let Some(asset_segment) = asset.iris_fee_path_segment() else {
            return Err(CctpError::TransferFeeEndpointUnavailable {
                asset,
                source_domain,
                destination_domain,
                reason: asset.fee_endpoint_unavailable_reason().to_string(),
            });
        };

        Ok(self.api_url().join(&format!(
            "{TRANSFER_FEES_PATH_V2_PREFIX}{asset_segment}/fees/{source_domain}/{destination_domain}"
        ))?)
    }

    /// Validates this bridge as a USDC route accepted by Circle's Forwarding
    /// Service.
    ///
    /// The returned route owns construction of the canonical version-1
    /// `cctp-forward` hook frame. High-level bridge burns keep
    /// `destinationCaller` permissionless, as required by Circle's generic
    /// Forwarding Service.
    pub fn forwarding_service_route(&self) -> Result<ForwardingServiceRoute> {
        ForwardingServiceRoute::new(self.source_chain, self.destination_chain)
    }

    /// Constructs the Iris fee URL for a Forwarding Service quote.
    ///
    /// Circle's forwarding quote extends the normal USDC route-fee endpoint
    /// with `forward=true` and returns fixed forwarding fee tiers alongside
    /// the percentage protocol fee.
    pub fn create_forwarding_fees_url(&self) -> Result<Url> {
        self.forwarding_service_route()?;
        let mut url = self.create_transfer_fees_url()?;
        url.query_pairs_mut()
            .append_pair(FORWARDING_SERVICE_QUERY_PARAMETER, "true");
        Ok(url)
    }

    /// Constructs the Iris API v2 URL for the global USDC Fast Transfer allowance.
    ///
    /// Circle documents this as:
    /// `/v2/fastBurn/USDC/allowance`.
    ///
    /// The allowance is global for the selected Iris environment. It is not
    /// specific to the bridge's source or destination route.
    ///
    /// # Errors
    ///
    /// Returns `CctpError::InvalidUrl` if URL construction fails.
    pub fn create_fast_transfer_allowance_url(&self) -> Result<Url> {
        Ok(self.api_url().join(FAST_TRANSFER_ALLOWANCE_PATH_V2)?)
    }

    /// Fetches all live transfer fee entries for this bridge's source and
    /// destination domain route.
    ///
    /// This is the authoritative SDK path for current CCTP v2 route fees.
    /// The chain-level [`CctpV2::fast_transfer_fee_bps`](crate::CctpV2::fast_transfer_fee_bps)
    /// helper reports static metadata only and currently returns
    /// [`FastTransferFee::Unknown`](crate::FastTransferFee::Unknown) for every
    /// Fast-capable source chain.
    ///
    /// Circle returns fees in basis points. Use [`Self::get_fast_transfer_fee`]
    /// or [`Self::calculate_fast_transfer_max_fee`] when preparing the `maxFee`
    /// argument for a fast transfer.
    ///
    /// # Errors
    ///
    /// Returns an error when the route is unsupported, the Iris request fails,
    /// or the JSON response cannot be decoded.
    pub async fn get_transfer_fees(&self) -> Result<Vec<TransferFee>> {
        self.get_transfer_fees_for_asset(CctpTransferAsset::Usdc)
            .await
    }

    /// Fetches all live transfer fee entries for this route and asset.
    ///
    /// The USDC burn fee API cannot quote EURC. A modeled EURC route returns
    /// [`CctpError::TransferFeeEndpointUnavailable`].
    pub async fn get_transfer_fees_for_asset(
        &self,
        asset: CctpTransferAsset,
    ) -> Result<Vec<TransferFee>> {
        let client = Client::builder()
            .timeout(Duration::from_secs(30))
            .build()
            .map_err(CctpError::Network)?;
        let url = self.create_transfer_fees_url_for_asset(asset)?;

        info!(
            url = %url,
            asset = %asset,
            source_chain = %self.source_chain,
            destination_chain = %self.destination_chain,
            event = "transfer_fee_request_started"
        );

        let response = self.fetch_iris_json_response(&client, &url).await?;
        response.error_for_status_ref()?;
        let response_text = response.text().await?;
        let fees: Vec<TransferFee> = serde_json::from_str(&response_text)?;

        info!(
            fee_count = fees.len(),
            event = "transfer_fee_request_complete"
        );

        Ok(fees)
    }

    /// Fetches live protocol and Forwarding Service fees for this USDC route.
    ///
    /// Each response entry includes the route's percentage protocol fee plus
    /// low, medium, and high fixed forwarding fee tiers in atomic USDC units.
    /// Circle recommends the medium tier or higher. Use
    /// [`ForwardingTransferFee::minimum_burn_plan`] to solve the final burn and
    /// both fee components together from a desired recipient amount.
    ///
    /// # Errors
    ///
    /// Returns [`CctpError::ForwardingServiceUnsupported`] when the
    /// destination is not accepted by Circle's Forwarding Service, or an error
    /// when the Iris request or response is invalid.
    pub async fn get_forwarding_fees(&self) -> Result<Vec<ForwardingTransferFee>> {
        let client = Client::builder()
            .timeout(Duration::from_secs(30))
            .build()
            .map_err(CctpError::Network)?;
        let url = self.create_forwarding_fees_url()?;

        info!(
            url = %url,
            source_chain = %self.source_chain,
            destination_chain = %self.destination_chain,
            event = "forwarding_fee_request_started"
        );

        let response = self.fetch_iris_json_response(&client, &url).await?;
        response.error_for_status_ref()?;
        let response_text = response.text().await?;
        let fees: Vec<ForwardingTransferFee> = serde_json::from_str(&response_text)?;

        info!(
            fee_count = fees.len(),
            event = "forwarding_fee_request_complete"
        );

        Ok(fees)
    }

    /// Fetches Circle's current global USDC Fast Transfer allowance.
    ///
    /// This no-wallet/no-RPC preflight lets callers compare the returned
    /// allowance against a planned Fast Transfer amount before choosing
    /// [`TransferMode::Fast`]. When allowance is
    /// insufficient, use a Standard Transfer or wait for the allowance to
    /// replenish.
    ///
    /// # Errors
    ///
    /// Returns an error when the Iris request fails or the JSON response cannot
    /// be decoded.
    pub async fn get_fast_transfer_allowance(&self) -> Result<FastTransferAllowance> {
        let client = Client::builder()
            .timeout(Duration::from_secs(30))
            .build()
            .map_err(CctpError::Network)?;
        let url = self.create_fast_transfer_allowance_url()?;

        info!(
            url = %url,
            source_chain = %self.source_chain,
            event = "fast_transfer_allowance_request_started"
        );

        let response = self.fetch_iris_json_response(&client, &url).await?;
        response.error_for_status_ref()?;
        let response_text = response.text().await?;
        let allowance: FastTransferAllowance = serde_json::from_str(&response_text)?;

        info!(
            allowance = %allowance.allowance,
            last_updated = %allowance.last_updated,
            event = "fast_transfer_allowance_request_complete"
        );

        Ok(allowance)
    }

    /// Fetches the live fee entry for the requested finality threshold.
    ///
    /// Returns `Ok(None)` when Iris returns no entry for the threshold.
    pub async fn get_transfer_fee(
        &self,
        finality_threshold: FinalityThreshold,
    ) -> Result<Option<TransferFee>> {
        self.get_transfer_fee_for_asset(CctpTransferAsset::Usdc, finality_threshold)
            .await
    }

    /// Fetches the live fee entry for the asset and finality threshold.
    ///
    /// Returns `Ok(None)` when Iris returns no entry for the threshold.
    pub async fn get_transfer_fee_for_asset(
        &self,
        asset: CctpTransferAsset,
        finality_threshold: FinalityThreshold,
    ) -> Result<Option<TransferFee>> {
        let fees = self.get_transfer_fees_for_asset(asset).await?;
        Ok(fees
            .into_iter()
            .find(|fee| fee.finality_threshold == finality_threshold.as_u32()))
    }

    /// Fetches the live Fast Transfer fee for this route, if Iris returns one.
    pub async fn get_fast_transfer_fee(&self) -> Result<Option<TransferFee>> {
        self.get_fast_transfer_fee_for_asset(CctpTransferAsset::Usdc)
            .await
    }

    /// Fetches the live Fast Transfer fee for this asset and route.
    ///
    /// Returns [`CctpError::FastTransferUnsupported`] without an HTTP request
    /// when Circle marks the configured source chain Fast Transfer N/A.
    pub async fn get_fast_transfer_fee_for_asset(
        &self,
        asset: CctpTransferAsset,
    ) -> Result<Option<TransferFee>> {
        self.ensure_fast_transfer_supported()?;
        self.get_transfer_fee_for_asset(asset, FinalityThreshold::Fast)
            .await
    }

    /// Fetches the live Standard Transfer fee for this route, if Iris returns one.
    pub async fn get_standard_transfer_fee(&self) -> Result<Option<TransferFee>> {
        self.get_standard_transfer_fee_for_asset(CctpTransferAsset::Usdc)
            .await
    }

    /// Fetches the live Standard Transfer fee for this asset and route.
    pub async fn get_standard_transfer_fee_for_asset(
        &self,
        asset: CctpTransferAsset,
    ) -> Result<Option<TransferFee>> {
        self.get_transfer_fee_for_asset(asset, FinalityThreshold::Standard)
            .await
    }

    /// Queries the source `TokenMessengerV2` for its minimum Standard Transfer
    /// fee for `amount`, in burn-token atomic units.
    ///
    /// This on-chain value is authoritative for fee-switch deployments and is
    /// distinct from the route fee metadata returned by Iris. The selector is
    /// not present on older deployments, so this method rejects unsupported
    /// source chains before making an RPC request. Circle currently exposes
    /// the fee switch on Sei only.
    pub async fn get_min_standard_transfer_fee_amount(&self, amount: U256) -> Result<U256> {
        self.ensure_standard_transfer_fee_switch_supported()?;
        let token_messenger = TokenMessengerV2Contract::new(
            self.token_messenger_v2_contract()?,
            self.source_provider.clone(),
        );
        Ok(token_messenger.get_min_fee_amount(amount).await?)
    }

    /// Fetches the live fast-transfer fee and calculates a buffered `maxFee`.
    ///
    /// `amount` is denominated in USDC atomic units. `buffer_percent = 20`
    /// returns a cap 20% above the current protocol fee.
    /// Use this immediately before constructing a fast-transfer
    /// [`TransferMode`] so the on-chain `maxFee` reflects the current route fee
    /// plus your selected buffer.
    ///
    /// # Errors
    ///
    /// Returns [`CctpError::FastTransferUnsupported`] when the source chain is
    /// Fast Transfer N/A, or [`CctpError::TransferFeeUnavailable`] when Iris
    /// does not return a Fast Transfer fee for the configured route.
    pub async fn calculate_fast_transfer_max_fee(
        &self,
        amount: U256,
        buffer_percent: u32,
    ) -> Result<U256> {
        self.calculate_fast_transfer_max_fee_for_asset(
            CctpTransferAsset::Usdc,
            amount,
            buffer_percent,
        )
        .await
    }

    /// Fetches the live fast-transfer fee for an asset and calculates a
    /// buffered `maxFee`.
    ///
    /// `amount` is denominated in the selected burn token's atomic units.
    ///
    /// # Errors
    ///
    /// Returns [`CctpError::FastTransferUnsupported`] when the source chain is
    /// Fast Transfer N/A,
    /// [`CctpError::TransferFeeEndpointUnavailable`] when this SDK has
    /// no compatible fee endpoint for `asset`, and
    /// [`CctpError::TransferFeeUnavailable`] when Iris returns no Fast Transfer
    /// fee for the configured route.
    pub async fn calculate_fast_transfer_max_fee_for_asset(
        &self,
        asset: CctpTransferAsset,
        amount: U256,
        buffer_percent: u32,
    ) -> Result<U256> {
        let Some(fee) = self.get_fast_transfer_fee_for_asset(asset).await? else {
            let (source_domain, destination_domain) = self.transfer_fee_domain_ids()?;
            return Err(CctpError::TransferFeeUnavailable {
                source_domain,
                destination_domain,
                finality_threshold: FinalityThreshold::Fast.as_u32(),
            });
        };

        Ok(fee.max_fee_with_buffer_percent(amount, buffer_percent)?)
    }

    /// Returns the first `MessageSent` event from the configured source
    /// transmitter for this protocol version. Logs from other contracts are ignored.
    ///
    /// **⚠️ WARNING**: For v2 transfers, the message extracted from transaction logs contains
    /// zeros in the nonce field (bytes 12-44). Circle's attestation service fills in the actual
    /// nonce before signing. If you need to mint tokens, use [`Self::get_attestation`] instead,
    /// which returns both the canonical message (with correct nonce) and attestation from Circle's API.
    ///
    /// This function is useful for:
    /// - Computing the message hash for tracking/monitoring purposes
    /// - Debugging and inspecting the message structure
    ///
    /// For actual token minting, use [`Self::get_attestation`] to get the correct message.
    ///
    /// # Arguments
    ///
    /// * `tx_hash`: The hash of the transaction to get the `MessageSent` event for
    ///
    /// # Returns
    ///
    /// Returns the message bytes (with zeros for nonce) and its hash
    pub async fn get_message_sent_event(
        &self,
        tx_hash: TxHash,
    ) -> Result<(Vec<u8>, FixedBytes<32>)> {
        let span =
            spans::get_message_sent_event(tx_hash, &self.source_chain, &self.destination_chain);

        async move {
            let tx_receipt = match self.source_provider.get_transaction_receipt(tx_hash).await {
                Ok(receipt) => receipt,
                Err(e) => {
                    spans::record_error_with_context(
                        "ReceiptRetrievalFailed",
                        &format!("Failed to get transaction receipt: {e}"),
                        Some("RPC call to get_transaction_receipt failed"),
                    );
                    error!(
                        error = %e,
                        event = "transaction_receipt_retrieval_failed"
                    );
                    return Err(e.into());
                }
            };

            if let Some(tx_receipt) = tx_receipt {
                let (message_sent_event, message_hash) = super::extract_message_sent(
                    tx_receipt.inner.logs(),
                    self.source_chain.message_transmitter_v2_address()?,
                    tx_hash,
                )?;

                info!(
                    message_hash = %hex::encode(message_hash),
                    message_length_bytes = message_sent_event.len(),
                    version = "v2",
                    fast_transfer = self.transfer_mode.is_fast(),
                    has_hooks = self.transfer_mode.has_hook(),
                    event = "message_sent_event_extracted"
                );

                Ok((message_sent_event, message_hash))
            } else {
                spans::record_error_with_context(
                    "TransactionNotFound",
                    "Transaction receipt not found",
                    Some("The transaction may not have been mined yet or the RPC node doesn't have it"),
                );
                error!(event = "transaction_not_found");
                Err(CctpError::TransactionNotFound { tx_hash })
            }
        }
        .instrument(span)
        .await
    }

    /// Gets the attestation and canonical message for a transaction from Circle's Iris API (v2)
    ///
    /// This method polls the Iris API until the attestation is ready or times out.
    /// Unlike CCTP v1 which uses message hashes, v2 uses the transaction hash directly.
    /// The source domain is automatically derived from the bridge's configured source chain.
    /// If several entries are ready, this returns the first ready entry in Iris response order,
    /// regardless of route. It does not identify a particular burn. Use
    /// [`Self::get_burn_attestation`] when recovering a specific burn.
    ///
    /// **Important**: For v2 transfers, the `MessageSent` event log contains a "template" message
    /// with zeros in the nonce field. Circle's attestation service fills in the actual nonce
    /// before signing. This method returns the canonical message from Circle's API with the
    /// correct nonce, which you MUST use for minting.
    ///
    /// # Arguments
    ///
    /// * `tx_hash` - The hash of the burn transaction on the source chain
    /// * `polling_config` - Configuration for polling behavior (attempts, intervals).
    ///   Use `PollingConfig::fast_transfer()` for fast transfers or `PollingConfig::default()` for standard.
    ///
    /// # Returns
    ///
    /// A tuple of `(message_bytes, attestation_bytes)` where:
    /// - `message_bytes`: The canonical message from Circle's API (with nonce filled in)
    /// - `attestation_bytes`: The signed attestation to submit to the destination chain
    ///
    /// # Errors
    ///
    /// Returns an error if:
    /// - The attestation request fails
    /// - Circle's API returns a failed status
    /// - The maximum number of attempts is reached (timeout)
    ///
    /// # Example
    ///
    /// ```rust,ignore
    /// use cctp_rs::PollingConfig;
    ///
    /// // Get attestation for a burn transaction with fast transfer polling
    /// let (message, attestation) = bridge.get_attestation(
    ///     burn_tx_hash,
    ///     PollingConfig::fast_transfer(),
    /// ).await?;
    ///
    /// // Or with custom retry settings
    /// let (message, attestation) = bridge.get_attestation(
    ///     burn_tx_hash,
    ///     PollingConfig::try_new(60, 10)?,
    /// ).await?;
    ///
    /// // Use the returned message (NOT from get_message_sent_event) for minting
    /// let mint_tx = bridge.mint(message, attestation, recipient).await?;
    /// ```
    pub async fn get_attestation(
        &self,
        tx_hash: TxHash,
        polling_config: PollingConfig,
    ) -> Result<(Vec<u8>, AttestationBytes)> {
        self.poll_attestation(
            tx_hash,
            polling_config,
            |response: V2AttestationResponse| {
                let count = response.messages.len();
                Ok((count, select_v2_attestation(&response.into_states())))
            },
        )
        .await
    }

    async fn poll_attestation<R: serde::de::DeserializeOwned>(
        &self,
        tx_hash: TxHash,
        polling_config: PollingConfig,
        select: impl Fn(R) -> Result<(usize, V2AttestationOutcome)>,
    ) -> Result<(Vec<u8>, AttestationBytes)> {
        let max_attempts = polling_config.max_attempts();
        let poll_interval = polling_config.poll_interval_secs();
        let started = tokio::time::Instant::now();

        let span = spans::get_v2_attestation_with_retry(
            tx_hash,
            &self.source_chain,
            &self.destination_chain,
            max_attempts,
            poll_interval,
        );

        async move {
            let client = Client::builder()
                .timeout(Duration::from_secs(30))
                .build()
                .map_err(CctpError::Network)?;
            let url = self.create_url(tx_hash)?;

            info!(
                url = %url,
                tx_hash = %tx_hash,
                version = "v2",
                fast_transfer = self.transfer_mode.is_fast(),
                finality_threshold = %self.finality_threshold(),
                event = "attestation_polling_started"
            );

            for attempt in 1..=max_attempts {
                let attempt_span = spans::get_attestation(&url, attempt);
                let attempt_result: Result<Option<(Vec<u8>, AttestationBytes)>> = async {
                    let response = match self.fetch_attestation_response(&client, &url).await {
                        Ok(r) => r,
                        Err(e) => {
                            spans::record_error_with_context(
                                "HttpRequestFailed",
                                &format!("Failed to fetch attestation: {e}"),
                                Some(&format!("Attempt {attempt}/{max_attempts}")),
                            );
                            error!(
                                error = %e,
                                attempt = attempt,
                                event = "attestation_http_request_failed"
                            );
                            return Err(e);
                        }
                    };

                    let status_code = response.status().as_u16();
                    let process_span = spans::process_attestation_response(status_code, attempt);

                    async {
                        // Handle rate limiting
                        if response.status() == reqwest::StatusCode::TOO_MANY_REQUESTS {
                            let secs = 5 * 60;
                            debug!(sleep_secs = secs, event = "rate_limit_exceeded");
                            sleep(Duration::from_secs(secs)).await;
                            return Ok(None);
                        }

                        // Handle 404 status - treat as pending since the attestation likely doesn't exist yet
                        if response.status() == reqwest::StatusCode::NOT_FOUND {
                            debug!(event = "attestation_not_found");
                            sleep(Duration::from_secs(poll_interval)).await;
                            return Ok(None);
                        }

                        // Ensure the response status is successful before trying to parse JSON
                        response.error_for_status_ref()?;

                        // Get response body as text first for better error logging
                        let response_text = response.text().await?;

                        let v2_response: R = match serde_json::from_str(&response_text) {
                            Ok(response) => response,
                            Err(e) => {
                                error!(
                                    error = %e,
                                    response_body = %response_text,
                                    tx_hash = %tx_hash,
                                    attempt = attempt,
                                    event = "attestation_decode_failed"
                                );
                                sleep(Duration::from_secs(poll_interval)).await;
                                return Ok(None);
                            }
                        };

                        let (message_count, outcome) = select(v2_response)?;
                        match outcome {
                            V2AttestationOutcome::Ready {
                                message: message_bytes,
                                attestation: attestation_bytes,
                            } => {
                                info!(
                                    message_length_bytes = message_bytes.len(),
                                    attestation_length_bytes = attestation_bytes.len(),
                                    message_count = message_count,
                                    version = "v2",
                                    fast_transfer = self.transfer_mode.is_fast(),
                                    event = "attestation_complete"
                                );
                                Ok(Some((message_bytes, attestation_bytes)))
                            }
                            V2AttestationOutcome::Failed => {
                                Err(super::attestation_api_reported_failed())
                            }
                            V2AttestationOutcome::Malformed(kind) => {
                                Err(super::malformed_attestation_response(kind))
                            }
                            V2AttestationOutcome::Pending => {
                                debug!(
                                    message_count = message_count,
                                    event = "attestation_pending"
                                );
                                sleep(Duration::from_secs(poll_interval)).await;
                                Ok(None)
                            }
                            V2AttestationOutcome::Empty => {
                                debug!(event = "no_messages_in_response");
                                sleep(Duration::from_secs(poll_interval)).await;
                                Ok(None)
                            }
                        }
                    }
                    .instrument(process_span)
                    .await
                }
                .instrument(attempt_span)
                .await;

                match attempt_result {
                    Ok(Some(pair)) => return Ok(pair),
                    Ok(None) => continue,
                    Err(e) => return Err(e),
                }
            }

            Err(super::attestation_timeout(
                polling_config,
                started.elapsed(),
            ))
        }
        .instrument(span)
        .await
    }

    /// Initiates a CCTP burn on the source chain using an explicit token address.
    ///
    /// This creates and sends the `depositForBurn` transaction and emits a
    /// `MessageSent` event. Prefer [`Self::burn_asset`] for USDC
    /// so the SDK validates route support and resolves the
    /// source token address before submitting RPC.
    /// Raw callers selecting a forwarding mode are responsible for passing
    /// USDC; [`Self::burn_asset`] enforces that asset boundary.
    ///
    /// # Arguments
    ///
    /// * `amount` - Amount to transfer in burn-token atomic units
    /// * `from` - Address that will send the transaction
    /// * `token_address` - CCTP burn token contract address on the source chain
    ///
    /// # Returns
    ///
    /// The transaction hash of the burn transaction
    ///
    /// # Errors
    ///
    /// Returns [`CctpError::FastTransferUnsupported`] before making an RPC call
    /// when a fast transfer mode is configured for a source chain where Circle
    /// marks Fast Transfer N/A.
    /// Returns [`CctpError::InvalidAmount`] before RPC when a Standard Transfer
    /// fee-switch or forwarding mode has a `max_fee` greater than or equal to
    /// `amount`.
    ///
    /// # Example
    ///
    /// ```rust,ignore
    /// # use cctp_rs::CctpV2Bridge;
    /// # use alloy_primitives::{Address, U256};
    /// # async fn example<P>(bridge: CctpV2Bridge<P>) -> Result<(), Box<dyn std::error::Error>>
    /// # where P: alloy_provider::Provider<alloy_network::Ethereum> + Clone
    /// # {
    /// let amount = U256::from(1_000_000); // 1 USDC
    /// let from_address = "0x742d35Cc6634C0532925a3b844Bc9e7595f8fA0d".parse()?;
    /// let usdc = "0xA0b86991c6218b36c1d19D4a2e9Eb0cE3606eB48".parse()?;
    ///
    /// let tx_hash = bridge.burn(amount, from_address, usdc).await?;
    /// # Ok(())
    /// # }
    /// ```
    pub async fn burn(
        &self,
        amount: U256,
        from: Address,
        token_address: Address,
    ) -> Result<TxHash> {
        self.validate_transfer_mode()?;
        let max_fee = self.transfer_mode.max_fee();
        if self.transfer_mode.uses_standard_transfer_fee_switch() && max_fee >= amount {
            return Err(
                AmountError::StandardTransferFeeNotLessThanAmount { max_fee, amount }.into(),
            );
        }
        if self.transfer_mode.is_forwarding() && max_fee >= amount {
            return Err(AmountError::ForwardingFeeNotLessThanAmount { max_fee, amount }.into());
        }
        let token_messenger_address = self.token_messenger_for_token(token_address)?;
        let destination_domain = self.destination_domain_id()?;

        let token_messenger =
            TokenMessengerV2Contract::new(token_messenger_address, self.source_provider.clone());

        // Wire values come from the same `TransferMode` helpers the accessors
        // expose, so `finality_threshold()` / `max_fee()` and the on-chain
        // `minFinalityThreshold` / `maxFee` cannot drift apart — the structural
        // defense behind the issue #218 fix.
        let min_finality_threshold = self.transfer_mode.finality_threshold().as_u32();

        // Match the enum variants directly: `TransferMode` is `#[non_exhaustive]`
        // for external callers, but exhaustiveness still applies in-crate, so a
        // new variant forces a compile error here until the wire shape is
        // decided.
        let tx_request = match &self.transfer_mode {
            TransferMode::Standard => token_messenger.deposit_for_burn_transaction(
                from,
                self.recipient,
                destination_domain,
                token_address,
                amount,
                min_finality_threshold,
            ),
            TransferMode::StandardWithFee { .. } => token_messenger
                .deposit_for_burn_with_fee_transaction(
                    from,
                    self.recipient,
                    destination_domain,
                    token_address,
                    amount,
                    max_fee,
                    min_finality_threshold,
                ),
            TransferMode::Fast { .. } => token_messenger.deposit_for_burn_fast_transaction(
                from,
                self.recipient,
                destination_domain,
                token_address,
                amount,
                max_fee,
                min_finality_threshold,
            ),
            TransferMode::StandardWithHook { hook_data }
            | TransferMode::StandardWithFeeAndHook { hook_data, .. }
            | TransferMode::FastWithHook { hook_data, .. } => token_messenger
                .deposit_for_burn_with_hooks_transaction(
                    from,
                    self.recipient,
                    destination_domain,
                    token_address,
                    amount,
                    max_fee,
                    min_finality_threshold,
                    hook_data.clone(),
                ),
            TransferMode::StandardForwarded { hook_data, .. }
            | TransferMode::FastForwarded { hook_data, .. } => token_messenger
                .deposit_for_burn_with_hooks_transaction(
                    from,
                    self.recipient,
                    destination_domain,
                    token_address,
                    amount,
                    max_fee,
                    min_finality_threshold,
                    hook_data.as_bytes().clone(),
                ),
        };

        info!(
            from = %from,
            amount = %amount,
            token_address = %token_address,
            destination_domain = %destination_domain,
            fast_transfer = self.transfer_mode.is_fast(),
            has_hooks = self.transfer_mode.has_hook(),
            finality_threshold = %self.transfer_mode.finality_threshold(),
            version = "v2",
            event = "burn_transaction_initiated"
        );

        let pending_tx = self.source_provider.send_transaction(tx_request).await?;
        let tx_hash = *pending_tx.tx_hash();

        info!(
            tx_hash = %tx_hash,
            version = "v2",
            event = "burn_transaction_sent"
        );

        Ok(tx_hash)
    }

    /// Initiates a burn for a modeled CCTP transfer asset.
    ///
    /// Use this method for USDC. EURC requires a different entry contract.
    ///
    /// # Errors
    ///
    /// Returns [`CctpError::UnsupportedAssetRoute`] when the configured route
    /// does not support `asset`, or any error returned by [`Self::burn`].
    pub async fn burn_asset(
        &self,
        asset: CctpTransferAsset,
        amount: U256,
        from: Address,
    ) -> Result<TxHash> {
        let token_address = self.source_token_address(asset)?;

        info!(
            asset = %asset,
            token_address = %token_address,
            source_chain = %self.source_chain,
            destination_chain = %self.destination_chain,
            version = "v2",
            event = "asset_burn_validated"
        );

        self.burn(amount, from, token_address).await
    }

    /// Submit a mint transaction on the destination chain without a prior nonce check.
    ///
    /// This submits `receiveMessage` with Circle's attestation. It does not wait
    /// for execution or check whether another relayer already used the nonce.
    /// Before RPC, this parses the full burn message, rejects a placeholder
    /// nonce, then checks that the header targets [`Self::destination_domain_id`].
    /// A mismatch returns [`CctpError::DestinationDomainMismatch`].
    /// Use [`Self::mint_if_needed`] to check for a prior relay first.
    ///
    /// # Arguments
    ///
    /// * `message_bytes` - The canonical burn message from [`Self::get_attestation`]
    /// * `attestation` - Circle's attestation signature for the message
    /// * `from` - Address that will submit the transaction (needs gas on destination chain)
    ///
    /// # Returns
    ///
    /// The submission hash returned by the destination RPC, not a receipt.
    /// The transaction may still be pending or revert. Use
    /// [`Self::wait_for_receive`] with the same canonical message to observe
    /// its nonce as used, or look up the hash to inspect this transaction.
    ///
    /// # Example
    ///
    /// ```rust,no_run
    /// # use cctp_rs::CctpV2Bridge;
    /// # use alloy_primitives::Address;
    /// # async fn example<P: alloy_provider::Provider + Clone>(
    /// #     bridge: CctpV2Bridge<P>, message: Vec<u8>, attestation: Vec<u8>, from: Address,
    /// # ) -> cctp_rs::Result<()> {
    /// let tx_hash = bridge.mint(message.clone(), attestation, from).await?;
    /// println!("Mint submitted: {tx_hash}");
    /// bridge.wait_for_receive(&message, None).await?;
    /// # Ok(())
    /// # }
    /// ```
    pub async fn mint(
        &self,
        message_bytes: Vec<u8>,
        attestation: AttestationBytes,
        from: Address,
    ) -> Result<TxHash> {
        self.attested_nonce(&message_bytes)?;
        self.submit_mint(message_bytes, attestation, from).await
    }

    fn attested_nonce(&self, message: &[u8]) -> Result<FixedBytes<32>> {
        let parsed = crate::ParsedV2Message::parse(message)?;
        let header = parsed.header();
        // MessageTransmitterV2 reserves zero as used. Querying an event
        // placeholder would report a successful relay even before attestation.
        if header.has_placeholder_nonce() {
            return Err(CctpError::PlaceholderNonce);
        }
        let expected = self.destination_domain_id()?;
        let actual = header.destination_domain();
        if actual != expected {
            return Err(CctpError::DestinationDomainMismatch { expected, actual });
        }
        Ok(header.nonce())
    }

    async fn submit_mint(
        &self,
        message_bytes: Vec<u8>,
        attestation: AttestationBytes,
        from: Address,
    ) -> Result<TxHash> {
        let message_transmitter_address = self.message_transmitter_v2_contract()?;

        let message_transmitter = MessageTransmitterV2Contract::new(
            message_transmitter_address,
            self.destination_provider.clone(),
        );

        info!(
            from = %from,
            message_len = message_bytes.len(),
            attestation_len = attestation.len(),
            version = "v2",
            event = "mint_transaction_initiated"
        );

        let tx_request = message_transmitter.receive_message_transaction(
            Bytes::from(message_bytes),
            Bytes::from(attestation),
            from,
        );

        let pending_tx = self
            .destination_provider
            .send_transaction(tx_request)
            .await?;
        let tx_hash = *pending_tx.tx_hash();

        info!(
            tx_hash = %tx_hash,
            version = "v2",
            evidence = "submission_hash",
            event = "mint_transaction_sent",
            "Destination RPC returned a mint submission hash"
        );

        Ok(tx_hash)
    }

    /// Check if a message has already been received on the destination chain
    ///
    /// Queries the destination transmitter's `usedNonces` mapping with the
    /// attested header nonce. The same checks as [`Self::mint`] reject malformed
    /// messages, placeholder nonces and destination mismatches before RPC.
    /// A status other than 0 or 1 returns [`CctpError::UnexpectedNonceStatus`].
    ///
    /// # Arguments
    ///
    /// * `message` - The canonical message bytes (from [`Self::get_attestation`])
    ///
    /// # Returns
    ///
    /// * `true` if the configured RPC reports that the exact nonce is used;
    ///   this does not establish finality or identify the relayer
    /// * `false` if the RPC reports that the nonce is unused; this does not
    ///   establish whether a transaction was submitted or is pending
    ///
    /// # Example
    ///
    /// ```rust,ignore
    /// let (message, _attestation) = bridge.get_attestation(
    ///     burn_tx,
    ///     PollingConfig::fast_transfer(),
    /// ).await?;
    /// if bridge.is_message_received(&message).await? {
    ///     println!("Destination RPC reports the attested nonce as used");
    /// }
    /// ```
    pub async fn is_message_received(&self, message: &[u8]) -> Result<bool> {
        let nonce = self.attested_nonce(message)?;
        self.is_nonce_used(nonce).await
    }

    async fn is_nonce_used(&self, nonce: FixedBytes<32>) -> Result<bool> {
        let message_transmitter_address = self.message_transmitter_v2_contract()?;
        let message_transmitter = MessageTransmitterV2Contract::new(
            message_transmitter_address,
            self.destination_provider.clone(),
        );

        debug!(
            nonce = %nonce,
            version = "v2",
            event = "checking_message_received_status"
        );

        Ok(message_transmitter.read_nonce(nonce.into()).await?)
    }

    /// Wait for receipt using an optional configuration.
    ///
    /// `None` selects [`ReceiptPolling::Default`], which checks immediately and
    /// allows 60 reads at five-second intervals. `Some(config)` uses both values
    /// exactly as supplied. In particular, `Some(PollingConfig::default())`
    /// selects 30 attempts at 60-second intervals.
    ///
    /// See [`Self::wait_for_receive_with_policy`] for named policies, message
    /// validation, errors and how to bound the wait.
    pub async fn wait_for_receive(
        &self,
        message: &[u8],
        polling_config: Option<PollingConfig>,
    ) -> Result<()> {
        let policy = polling_config.map_or(ReceiptPolling::Default, ReceiptPolling::Custom);
        self.wait_for_receive_with_policy(message, policy).await
    }

    /// Wait until the destination RPC reports the attested nonce as used.
    ///
    /// This only observes receipt; it does not submit a mint. Use it to watch
    /// for a relay or observe your own submission. The message must pass the
    /// destination and nonce checks described in [`Self::mint`] before polling.
    ///
    /// The first read starts immediately. Every unused reply triggers a sleep,
    /// including the last one. A pending read can outlast the entire interval
    /// budget. Use [`tokio::time::timeout`] to limit the whole observation,
    /// including RPC time. Stopping observation cannot cancel a submitted mint.
    ///
    /// # Arguments
    ///
    /// * `message` - The canonical message bytes (from [`Self::get_attestation`])
    /// * `policy` - Use [`ReceiptPolling::resolve`] to show the schedule before waiting.
    ///
    /// # Returns
    ///
    /// * `Ok(())` when the configured RPC reports the attested nonce as used.
    ///   This does not identify the relayer or establish finalized settlement.
    /// * [`CctpError::UnexpectedNonceStatus`] immediately for an unexpected nonce status
    /// * [`CctpError::ReceiveTimeout`] after all attempts returned unused and
    ///   the final sleep completed. This does not cancel a mint, establish
    ///   transaction failure, or imply that submitting again is safe.
    ///
    /// # Example
    ///
    /// ```no_run
    /// use alloy_provider::Provider;
    /// use cctp_rs::{CctpV2Bridge, ReceiptPolling};
    /// use std::time::Duration;
    ///
    /// async fn observe<P: Provider + Clone>(
    ///     bridge: &CctpV2Bridge<P>,
    ///     message: &[u8],
    /// ) -> Result<(), Box<dyn std::error::Error>> {
    ///     let wait = bridge.wait_for_receive_with_policy(message, ReceiptPolling::Default);
    ///     // The outer error is Tokio's Elapsed. The inner error is CctpError.
    ///     tokio::time::timeout(Duration::from_secs(360), wait).await??;
    ///     Ok(())
    /// }
    /// ```
    pub async fn wait_for_receive_with_policy(
        &self,
        message: &[u8],
        policy: ReceiptPolling,
    ) -> Result<()> {
        let nonce = self.attested_nonce(message)?;
        let polling_config = policy.resolve();
        let max_attempts = polling_config.max_attempts();
        let poll_interval = polling_config.poll_interval_secs();

        let message_hash = alloy_primitives::keccak256(message);
        let span = spans::wait_for_receive(
            &message_hash,
            &self.source_chain,
            &self.destination_chain,
            max_attempts,
            poll_interval,
        );

        async move {
            info!(
                max_attempts = max_attempts,
                poll_interval_secs = poll_interval,
                interval_budget_secs = polling_config.total_timeout_secs(),
                fast_transfer = self.transfer_mode.is_fast(),
                version = "v2",
                event = "wait_for_receive_started"
            );

            for attempt in 1..=max_attempts {
                if self.is_nonce_used(nonce).await? {
                    info!(
                        attempt = attempt,
                        version = "v2",
                        evidence = "used_nonce",
                        event = "message_received_confirmed",
                        "Destination RPC reports the attested nonce as used"
                    );
                    return Ok(());
                }

                debug!(
                    attempt = attempt,
                    max_attempts = max_attempts,
                    version = "v2",
                    event = "message_not_yet_received"
                );

                sleep(Duration::from_secs(poll_interval)).await;
            }

            spans::record_error_with_context(
                "ReceiveTimeout",
                &format!(
                    "wait_for_receive polling timed out after {max_attempts} attempts"
                ),
                Some(&format!(
                    "Poll interval: {poll_interval} seconds; no used nonce was observed during this wait"
                )),
            );
            error!(
                max_attempts = max_attempts,
                poll_interval_secs = poll_interval,
                version = "v2",
                error_type = "ReceiveTimeout",
                event = "wait_for_receive_timeout",
                "No used nonce observed before the receipt polling budget expired"
            );

            Err(CctpError::ReceiveTimeout)
        }
        .instrument(span)
        .await
    }

    /// Submit a mint only if the destination transmitter reports the attested nonce as unused.
    ///
    /// The message must pass the same checks as [`Self::mint`] before preflight.
    /// An unexpected nonce status at preflight stops submission with
    /// [`CctpError::UnexpectedNonceStatus`].
    /// If submission fails with a [possible relay error](CctpError::is_already_relayed),
    /// this checks the same nonce once more, with a 30-second timeout on that
    /// read. An unused nonce, unexpected status, failed read or timeout returns
    /// the original submission error. This call does not resubmit. A later call
    /// can submit again while an attempt is pending; track the returned hash.
    ///
    /// # Arguments
    ///
    /// * `message_bytes` - The canonical message (from [`Self::get_attestation`])
    /// * `attestation` - Circle's attestation signature
    /// * `from` - Address to submit the transaction from
    ///
    /// # Returns
    ///
    /// * `Ok(MintResult::Minted(tx_hash))` when the RPC returns a submission
    ///   hash. Keep that hash and use [`Self::wait_for_receive`] with the same
    ///   canonical message to observe receipt.
    /// * `Ok(MintResult::AlreadyRelayed)` if either check observes the nonce as
    ///   used, without attributing it to a particular relayer.
    ///
    /// # Example
    ///
    /// ```rust,no_run
    /// # use alloy_primitives::Address;
    /// # use cctp_rs::{CctpV2Bridge, MintResult};
    /// # async fn example<P: alloy_provider::Provider + Clone>(
    /// #     bridge: CctpV2Bridge<P>, message: Vec<u8>, attestation: Vec<u8>, from: Address,
    /// # ) -> cctp_rs::Result<()> {
    /// let result = bridge.mint_if_needed(message.clone(), attestation, from).await?;
    /// if let MintResult::Minted(tx) = result {
    ///     println!("Mint submitted: {tx}");
    ///     bridge.wait_for_receive(&message, None).await?;
    /// }
    /// println!("Destination RPC reports the attested nonce as used");
    /// # Ok(())
    /// # }
    /// ```
    pub async fn mint_if_needed(
        &self,
        message_bytes: Vec<u8>,
        attestation: AttestationBytes,
        from: Address,
    ) -> Result<MintResult> {
        let nonce = self.attested_nonce(&message_bytes)?;
        if self.is_nonce_used(nonce).await? {
            info!(
                version = "v2",
                evidence = "used_nonce",
                event = "mint_skipped_already_relayed",
                "Skipped mint because the destination RPC reports the attested nonce as used"
            );
            return Ok(MintResult::AlreadyRelayed);
        }

        // Attempt to mint
        match self.submit_mint(message_bytes, attestation, from).await {
            Ok(tx_hash) => {
                info!(
                    tx_hash = %tx_hash,
                    version = "v2",
                    evidence = "submission_hash",
                    event = "mint_if_needed_successful",
                    "Destination RPC returned a mint submission hash; receipt not checked"
                );
                Ok(MintResult::Minted(tx_hash))
            }
            Err(e) if e.is_already_relayed() => {
                // The error may refer to the sender's account nonce. Only a
                // positive CCTP receipt can supersede the submission error.
                let recheck = tokio::time::timeout(
                    Duration::from_secs(crate::DEFAULT_TIMEOUT_SECS),
                    self.is_nonce_used(nonce),
                )
                .await;
                if matches!(recheck, Ok(Ok(true))) {
                    info!(
                        original_error = %e,
                        version = "v2",
                        evidence = "used_nonce",
                        event = "mint_raced_by_relayer",
                        "Destination RPC reports the attested nonce as used after a submission error"
                    );
                    Ok(MintResult::AlreadyRelayed)
                } else {
                    Err(e)
                }
            }
            Err(e) => Err(e),
        }
    }

    /// Get the current ERC20 allowance for the `TokenMessenger` contract
    ///
    /// Use this to check if approval is needed before calling `burn`.
    ///
    /// # Arguments
    ///
    /// * `token_address` - The ERC20 token contract address (e.g., USDC)
    /// * `owner` - The address that owns the tokens
    ///
    /// # Returns
    ///
    /// The current allowance amount
    ///
    /// # Example
    ///
    /// ```rust,ignore
    /// # use cctp_rs::CctpV2Bridge;
    /// # use alloy_primitives::{Address, U256};
    /// # async fn example<P>(bridge: CctpV2Bridge<P>) -> Result<(), Box<dyn std::error::Error>>
    /// # where P: alloy_provider::Provider<alloy_network::Ethereum> + Clone
    /// # {
    /// let usdc = "0xA0b86991c6218b36c1d19D4a2e9Eb0cE3606eB48".parse()?;
    /// let owner = "0x742d35Cc6634C0532925a3b844Bc9e7595f8fA0d".parse()?;
    ///
    /// let allowance = bridge.get_allowance(usdc, owner).await?;
    /// if allowance < U256::from(1_000_000) {
    ///     // Need to approve first
    /// }
    /// # Ok(())
    /// # }
    /// ```
    pub async fn get_allowance(&self, token_address: Address, owner: Address) -> Result<U256> {
        let spender = self.token_messenger_for_token(token_address)?;
        let erc20 = Erc20Contract::new(token_address, self.source_provider.clone());

        Ok(erc20.allowance(owner, spender).await?)
    }

    /// Gets the current ERC20 allowance for a modeled transfer asset.
    ///
    /// This validates the configured bridge route for `asset` and resolves the
    /// source-chain token address before querying allowance for the
    /// `TokenMessengerV2` spender.
    ///
    /// Use only for USDC. EURC requires a different spender and service.
    pub async fn get_asset_allowance(
        &self,
        asset: CctpTransferAsset,
        owner: Address,
    ) -> Result<U256> {
        let token_address = self.source_token_address(asset)?;
        self.get_allowance(token_address, owner).await
    }

    /// Approve the `TokenMessenger` contract to spend tokens
    ///
    /// This must be called before `burn` if the `TokenMessenger` doesn't have
    /// sufficient allowance to transfer the desired amount.
    ///
    /// # Arguments
    ///
    /// * `token_address` - The ERC20 token contract address (e.g., USDC)
    /// * `owner` - The address that owns the tokens and will sign the transaction
    /// * `amount` - The amount to approve
    ///
    /// # Returns
    ///
    /// The transaction hash of the approval transaction
    ///
    /// # Example
    ///
    /// ```rust,ignore
    /// # use cctp_rs::CctpV2Bridge;
    /// # use alloy_primitives::{Address, U256};
    /// # async fn example<P>(bridge: CctpV2Bridge<P>) -> Result<(), Box<dyn std::error::Error>>
    /// # where P: alloy_provider::Provider<alloy_network::Ethereum> + Clone
    /// # {
    /// let usdc = "0xA0b86991c6218b36c1d19D4a2e9Eb0cE3606eB48".parse()?;
    /// let owner = "0x742d35Cc6634C0532925a3b844Bc9e7595f8fA0d".parse()?;
    /// let amount = U256::from(1_000_000); // 1 USDC
    ///
    /// // Check allowance first
    /// let allowance = bridge.get_allowance(usdc, owner).await?;
    /// if allowance < amount {
    ///     let tx_hash = bridge.approve(usdc, owner, amount).await?;
    ///     println!("Approved: {}", tx_hash);
    /// }
    ///
    /// // Now burn is safe to call
    /// let burn_tx = bridge.burn(amount, owner, usdc).await?;
    /// # Ok(())
    /// # }
    /// ```
    pub async fn approve(
        &self,
        token_address: Address,
        owner: Address,
        amount: U256,
    ) -> Result<TxHash> {
        let spender = self.token_messenger_for_token(token_address)?;
        let erc20 = Erc20Contract::new(token_address, self.source_provider.clone());

        let tx_request = erc20.approve_transaction(owner, spender, amount);

        info!(
            owner = %owner,
            spender = %spender,
            amount = %amount,
            token_address = %token_address,
            version = "v2",
            event = "approval_transaction_initiated"
        );

        let pending_tx = self.source_provider.send_transaction(tx_request).await?;
        let tx_hash = *pending_tx.tx_hash();

        info!(
            tx_hash = %tx_hash,
            version = "v2",
            event = "approval_transaction_sent"
        );

        Ok(tx_hash)
    }

    /// Approves the `TokenMessengerV2` contract to spend a modeled transfer
    /// asset.
    ///
    /// This validates the configured bridge route for `asset` and resolves the
    /// source-chain token address before submitting the ERC-20 approval.
    ///
    /// Use only for USDC. EURC requires a different spender and service.
    pub async fn approve_asset(
        &self,
        asset: CctpTransferAsset,
        owner: Address,
        amount: U256,
    ) -> Result<TxHash> {
        let token_address = self.source_token_address(asset)?;
        self.approve(token_address, owner, amount).await
    }

    /// Check if approval is needed and approve if necessary
    ///
    /// This is a convenience method that combines `get_allowance` and `approve`.
    /// It only sends an approval transaction if the current allowance is less than
    /// the requested amount.
    ///
    /// # Arguments
    ///
    /// * `token_address` - The ERC20 token contract address (e.g., USDC)
    /// * `owner` - The address that owns the tokens
    /// * `amount` - The amount that needs to be approved
    ///
    /// # Returns
    ///
    /// `Some(tx_hash)` if an approval was sent, `None` if approval was already sufficient
    ///
    /// # Example
    ///
    /// ```rust,ignore
    /// # use cctp_rs::CctpV2Bridge;
    /// # use alloy_primitives::{Address, U256};
    /// # async fn example<P>(bridge: CctpV2Bridge<P>) -> Result<(), Box<dyn std::error::Error>>
    /// # where P: alloy_provider::Provider<alloy_network::Ethereum> + Clone
    /// # {
    /// let usdc = "0xA0b86991c6218b36c1d19D4a2e9Eb0cE3606eB48".parse()?;
    /// let owner = "0x742d35Cc6634C0532925a3b844Bc9e7595f8fA0d".parse()?;
    /// let amount = U256::from(1_000_000);
    ///
    /// // Approve if needed, then burn
    /// if let Some(approval_tx) = bridge.ensure_approval(usdc, owner, amount).await? {
    ///     println!("Approval sent: {}", approval_tx);
    /// }
    /// let burn_tx = bridge.burn(amount, owner, usdc).await?;
    /// # Ok(())
    /// # }
    /// ```
    pub async fn ensure_approval(
        &self,
        token_address: Address,
        owner: Address,
        amount: U256,
    ) -> Result<Option<TxHash>> {
        let current_allowance = self.get_allowance(token_address, owner).await?;

        if current_allowance >= amount {
            info!(
                owner = %owner,
                current_allowance = %current_allowance,
                required_amount = %amount,
                token_address = %token_address,
                version = "v2",
                event = "approval_not_needed"
            );
            return Ok(None);
        }

        info!(
            owner = %owner,
            current_allowance = %current_allowance,
            required_amount = %amount,
            token_address = %token_address,
            version = "v2",
            event = "approval_needed"
        );

        let tx_hash = self.approve(token_address, owner, amount).await?;
        Ok(Some(tx_hash))
    }

    /// Checks if approval is needed for a modeled transfer asset and approves
    /// if necessary.
    ///
    /// This validates the configured bridge route for `asset` and resolves the
    /// source-chain token address before checking allowance.
    ///
    /// Use only for USDC. EURC requires a different spender and service.
    pub async fn ensure_asset_approval(
        &self,
        asset: CctpTransferAsset,
        owner: Address,
        amount: U256,
    ) -> Result<Option<TxHash>> {
        let token_address = self.source_token_address(asset)?;
        self.ensure_approval(token_address, owner, amount).await
    }

    /// Burn a token, fetch its attestation, and submit a destination mint.
    ///
    /// This uses raw [`Self::mint`], not [`Self::mint_if_needed`]: it neither
    /// checks for a prior relay nor waits for destination receipt. A later
    /// error does not undo a submitted burn. Use [`Self::submit_transfer_asset`]
    /// or separate burn and mint calls to retain the burn hash on later errors.
    ///
    /// Prefer [`Self::transfer_asset`] for USDC. Do not use this method for EURC.
    ///
    /// # Arguments
    ///
    /// * `amount` - Amount to transfer in burn-token atomic units
    /// * `from` - Address initiating the transfer
    /// * `token_address` - CCTP burn token contract address on the source chain
    ///
    /// # Returns
    ///
    /// The source burn hash and destination mint submission hash. A returned
    /// mint hash does not establish successful execution or finality.
    ///
    /// # Errors
    ///
    /// Returns [`CctpError::ForwardingServiceSelfRelayUnsupported`] before the
    /// source burn when a forwarding mode is configured. Forwarded burns must
    /// let Circle relay the destination mint; use [`Self::burn`] or
    /// [`Self::burn_asset`] followed by [`Self::wait_for_receive`].
    ///
    /// # Example
    ///
    /// ```rust,ignore
    /// # use cctp_rs::CctpV2Bridge;
    /// # use alloy_primitives::{Address, U256};
    /// # async fn example<P>(bridge: CctpV2Bridge<P>) -> Result<(), Box<dyn std::error::Error>>
    /// # where P: alloy_provider::Provider<alloy_network::Ethereum> + Clone
    /// # {
    /// let amount = U256::from(1_000_000); // 1 USDC
    /// let from_address = "0x742d35Cc6634C0532925a3b844Bc9e7595f8fA0d".parse()?;
    /// let usdc = "0xA0b86991c6218b36c1d19D4a2e9Eb0cE3606eB48".parse()?;
    ///
    /// let (burn_tx, mint_tx) = bridge.transfer(amount, from_address, usdc).await?;
    /// println!("Burn: {burn_tx}; mint submitted: {mint_tx}");
    /// # Ok(())
    /// # }
    /// ```
    pub async fn transfer(
        &self,
        amount: U256,
        from: Address,
        token_address: Address,
    ) -> Result<(TxHash, TxHash)> {
        self.submit_transfer(amount, from, token_address)
            .await
            .map_err(V2TransferSubmissionError::into_cctp_error)
    }

    async fn submit_transfer(
        &self,
        amount: U256,
        from: Address,
        token_address: Address,
    ) -> std::result::Result<(TxHash, TxHash), V2TransferSubmissionError> {
        if self.transfer_mode.is_forwarding() {
            return Err(V2TransferSubmissionError::no_burn_hash(
                CctpError::ForwardingServiceSelfRelayUnsupported,
            ));
        }

        info!(
            amount = %amount,
            from = %from,
            token_address = %token_address,
            source_chain = ?self.source_chain,
            destination_chain = ?self.destination_chain,
            fast_transfer = self.transfer_mode.is_fast(),
            has_hooks = self.transfer_mode.has_hook(),
            version = "v2",
            event = "full_transfer_initiated"
        );

        // Step 1: Burn tokens on source chain
        let burn_tx_hash = self
            .burn(amount, from, token_address)
            .await
            .map_err(V2TransferSubmissionError::no_burn_hash)?;

        info!(
            burn_tx_hash = %burn_tx_hash,
            event = "waiting_for_message_sent_event"
        );

        // Step 2: Poll for attestation and get canonical message from Circle's API
        // Note: The MessageSent event log contains zeros in the nonce field.
        // Circle fills in the actual nonce before signing, so we must use the message
        // returned by get_attestation (from Circle's API), not from the event log.
        let polling_config = if self.transfer_mode.is_fast() {
            PollingConfig::fast_transfer()
        } else {
            PollingConfig::default()
        };
        let (message_bytes, attestation) = self
            .get_attestation(burn_tx_hash, polling_config)
            .await
            .map_err(|source| V2TransferSubmissionError::Attestation {
                burn_tx_hash,
                source: Box::new(source),
            })?;

        info!(
            burn_tx_hash = %burn_tx_hash,
            message_len = message_bytes.len(),
            attestation_len = attestation.len(),
            event = "attestation_received"
        );

        // Step 3: Submit the destination mint without waiting for execution.
        let mint_tx_hash = self
            .mint(message_bytes, attestation, from)
            .await
            .map_err(|source| V2TransferSubmissionError::MintSubmission {
                burn_tx_hash,
                source: Box::new(source),
            })?;

        info!(
            burn_tx_hash = %burn_tx_hash,
            mint_tx_hash = %mint_tx_hash,
            version = "v2",
            evidence = "submission_hash",
            event = "full_transfer_completed",
            "Burn and mint submission hashes returned; destination receipt not checked"
        );

        Ok((burn_tx_hash, mint_tx_hash))
    }

    /// Burn a modeled CCTP asset, fetch its attestation, and submit a mint.
    ///
    /// This validates the asset and route and uses the same submission path
    /// as [`Self::transfer`]. It returns submission hashes, with no prior-relay
    /// check or receipt wait. Use [`Self::submit_transfer_asset`] to retain a
    /// known burn hash if a later step fails.
    ///
    /// Use only for USDC. EURC requires a different spender and service.
    pub async fn transfer_asset(
        &self,
        asset: CctpTransferAsset,
        amount: U256,
        from: Address,
    ) -> Result<(TxHash, TxHash)> {
        self.submit_transfer_asset(asset, amount, from)
            .await
            .map_err(V2TransferSubmissionError::into_cctp_error)
    }

    /// Submit a USDC transfer, retaining a known burn hash on later failure.
    ///
    /// This has the same submission behavior as [`Self::transfer_asset`]. It
    /// requires an existing token allowance, rejects forwarding modes, uses
    /// raw [`Self::mint`] without checking for a prior relay, and does not wait
    /// for destination execution. A successful result is the source burn hash
    /// and destination mint submission hash, not a receipt.
    ///
    /// If a later step fails, use [`V2TransferSubmissionError::burn_tx_hash`]
    /// to retain the original burn identity. Use [`Self::get_burn_attestation`]
    /// with an exact selector and [`Self::is_message_received`] to observe
    /// receipt without sending another transaction. Before retrying an
    /// ambiguous submission, inspect the relevant wallet's transaction history.
    /// A missing hash is not proof that a source transaction was not broadcast.
    /// This method never retries a transaction submission itself. If progress
    /// must survive cancellation or process exit, call [`Self::burn_asset`]
    /// separately and persist its hash before requesting attestation.
    ///
    /// ```no_run
    /// # use alloy_primitives::{Address, TxHash, U256};
    /// # use cctp_rs::{CctpTransferAsset, CctpV2Bridge, V2TransferSubmissionError};
    /// # async fn submit<P: alloy_provider::Provider + Clone>(
    /// #     bridge: &CctpV2Bridge<P>, amount: U256, from: Address,
    /// # ) -> Result<(TxHash, TxHash), V2TransferSubmissionError> {
    /// let result = bridge.submit_transfer_asset(CctpTransferAsset::Usdc, amount, from).await;
    /// if let Err(error) = &result {
    ///     if let Some(burn) = error.burn_tx_hash() {
    ///         eprintln!("Investigate existing burn {burn}: {error}");
    ///     }
    /// }
    /// result
    /// # }
    /// ```
    pub async fn submit_transfer_asset(
        &self,
        asset: CctpTransferAsset,
        amount: U256,
        from: Address,
    ) -> std::result::Result<(TxHash, TxHash), V2TransferSubmissionError> {
        let token_address = self
            .source_token_address(asset)
            .map_err(V2TransferSubmissionError::no_burn_hash)?;
        self.submit_transfer(amount, from, token_address).await
    }

    /// Constructs the Iris API v2 URL for attestation polling
    ///
    /// The v2 API uses a different endpoint format than v1:
    /// - V1: `/v1/attestations/{messageHash}`
    /// - V2: `/v2/messages/{sourceDomain}?transactionHash={txHash}`
    ///
    /// # Arguments
    ///
    /// * `tx_hash` - The transaction hash of the burn transaction on the source chain
    ///
    /// # Returns
    ///
    /// The v2 messages endpoint URL with source domain and transaction hash
    ///
    /// # Errors
    ///
    /// Returns `CctpError::InvalidUrl` if URL construction fails, or
    /// `CctpError::UnsupportedChain` if the source chain doesn't have a v2 domain ID.
    ///
    /// # Example
    ///
    /// ```rust,no_run
    /// # use cctp_rs::{CctpV2 as _, CctpV2Bridge};
    /// # use alloy_primitives::TxHash;
    /// # fn example<P>(bridge: &CctpV2Bridge<P>)
    /// # where P: alloy_provider::Provider<alloy_network::Ethereum> + Clone
    /// # {
    /// let tx_hash = TxHash::repeat_byte(0x12);
    /// let url = bridge.create_url(tx_hash).unwrap();
    /// // URL format: https://iris-api.circle.com/v2/messages/0?transactionHash=0x123...
    /// let domain = bridge.source_chain().cctp_v2_domain_id().unwrap().as_u32();
    /// assert_eq!(url.path(), format!("/v2/messages/{domain}"));
    /// assert_eq!(url.query(), Some(format!("transactionHash={tx_hash}").as_str()));
    /// # }
    /// ```
    ///
    /// See <https://developers.circle.com/cctp/transfer-usdc-on-testnet-from-ethereum-to-avalanche>
    pub fn create_url(&self, tx_hash: TxHash) -> Result<Url> {
        let source_domain = self.source_chain.cctp_v2_domain_id()?.as_u32();
        Ok(self.api_url().join(&format!(
            "{MESSAGES_PATH_V2}{source_domain}?transactionHash={tx_hash}"
        ))?)
    }

    fn transfer_fee_domain_ids(&self) -> Result<(u32, u32)> {
        Ok((
            self.source_chain.cctp_v2_domain_id()?.as_u32(),
            self.destination_chain.cctp_v2_domain_id()?.as_u32(),
        ))
    }

    fn validated_asset_route(&self, asset: CctpTransferAsset) -> Result<CctpV2Route> {
        if self.transfer_mode.is_forwarding() && asset != CctpTransferAsset::Usdc {
            return Err(CctpError::ForwardingServiceAssetUnsupported { asset });
        }
        CctpV2Route::for_asset(self.source_chain, self.destination_chain, asset)
    }

    /// Fetches the attestation response from the CCTP v2 API
    ///
    /// # Arguments
    ///
    /// * `client`: The HTTP client to use
    /// * `url`: The URL to get the attestation from
    ///
    async fn fetch_attestation_response(&self, client: &Client, url: &Url) -> Result<Response> {
        client
            .get(url.as_str())
            .send()
            .await
            .map_err(CctpError::Network)
    }

    /// Fetches a JSON response from the CCTP v2 API.
    async fn fetch_iris_json_response(&self, client: &Client, url: &Url) -> Result<Response> {
        client
            .get(url.as_str())
            .header(reqwest::header::ACCEPT, "application/json")
            .send()
            .await
            .map_err(CctpError::Network)
    }
}

// Implement CctpBridge trait for v2 CctpV2 struct
#[async_trait]
impl<P: Provider<Ethereum> + Clone> CctpBridge for CctpV2<P> {
    fn source_chain(&self) -> NamedChain {
        self.source_chain
    }

    fn destination_chain(&self) -> NamedChain {
        self.destination_chain
    }

    fn recipient(&self) -> Address {
        self.recipient
    }

    async fn get_message_sent_event(&self, tx_hash: TxHash) -> Result<(Vec<u8>, FixedBytes<32>)> {
        self.get_message_sent_event(tx_hash).await
    }

    fn supports_fast_transfer(&self) -> bool {
        self.transfer_mode.is_fast()
            && matches!(self.source_chain.supports_fast_transfer(), Ok(true))
    }

    fn supports_hooks(&self) -> bool {
        self.transfer_mode.has_hook()
    }

    fn finality_threshold(&self) -> Option<FinalityThreshold> {
        Some(self.finality_threshold())
    }
}

/// The action a single poll of the v2 attestation API should take, derived
/// from scanning every message Circle returned for the transaction.
///
/// A v2 query is keyed by transaction hash, and one transaction can emit
/// multiple `MessageSent` events, so the response array may hold a mix of
/// pending, complete, and failed entries. Selecting on the array as a whole
/// keeps a usable attestation from being missed because it sat behind a
/// pending or failed sibling.
#[derive(Debug, PartialEq, Eq)]
enum V2AttestationOutcome {
    /// A complete message carrying both message and attestation bytes.
    Ready {
        message: Vec<u8>,
        attestation: AttestationBytes,
    },
    /// No usable message yet, but at least one is still pending — keep polling.
    Pending,
    /// Iris returned an invalid status/payload combination.
    Malformed(AttestationFailureKind),
    /// Every message reported failure and none carried usable data.
    Failed,
    /// The response held no messages — keep polling.
    Empty,
}

/// Chooses what to do with a v2 attestation response's message array.
///
/// Precedence, highest first:
/// 1. Any `Complete` message with both fields present succeeds, even if a
///    sibling has failed.
/// 2. A still-pending message means keep polling — a failed sibling does not
///    end the transaction while another message may yet complete.
/// 3. A malformed status/payload combination is surfaced (attestation checked
///    before message for a malformed `Complete`, matching the prior path).
/// 4. With nothing pending, malformed, or usable, an all-failed response fails.
/// 5. An empty array keeps polling.
fn select_v2_attestation(messages: &[AttestationState<V2Attestation>]) -> V2AttestationOutcome {
    if let Some(ready) = messages.iter().find_map(|message| match message {
        AttestationState::Ready(ready) => Some(ready),
        _ => None,
    }) {
        return V2AttestationOutcome::Ready {
            message: ready.message.clone(),
            attestation: ready.attestation.clone(),
        };
    }

    if messages
        .iter()
        .any(|message| matches!(message, AttestationState::Pending))
    {
        return V2AttestationOutcome::Pending;
    }

    if let Some(kind) = messages.iter().find_map(|message| match message {
        AttestationState::Malformed(kind) => Some(*kind),
        _ => None,
    }) {
        return V2AttestationOutcome::Malformed(kind);
    }

    if messages
        .iter()
        .any(|message| matches!(message, AttestationState::Failed))
    {
        return V2AttestationOutcome::Failed;
    }

    V2AttestationOutcome::Empty
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{AttestationStatus, V2Message};
    use alloy_chains::NamedChain;
    use alloy_primitives::{Address, FixedBytes};
    use alloy_provider::ProviderBuilder;
    use rstest::rstest;

    #[rstest]
    #[case(NamedChain::Mainnet, NamedChain::Linea)]
    #[case(NamedChain::Arbitrum, NamedChain::Sonic)]
    #[case(NamedChain::Base, NamedChain::Sei)]
    #[case(NamedChain::Sepolia, NamedChain::BaseSepolia)]
    fn test_v2_cross_chain_compatibility(
        #[case] source: NamedChain,
        #[case] destination: NamedChain,
    ) {
        // Test that chains support v2
        assert!(source.supports_cctp_v2());
        assert!(destination.supports_cctp_v2());

        // Test that we can get domain IDs for supported chains
        assert!(source.cctp_v2_domain_id().is_ok());
        assert!(destination.cctp_v2_domain_id().is_ok());
        assert!(source.token_messenger_v2_address().is_ok());
        assert!(destination.message_transmitter_v2_address().is_ok());
    }

    #[test]
    fn test_v2_unsupported_chain_error() {
        let result = NamedChain::Moonbeam.token_messenger_v2_address();
        assert!(result.is_err());
    }

    #[test]
    fn test_v2_messages_url_format_mainnet() {
        let provider =
            ProviderBuilder::new().connect_http("http://localhost:8545".parse().unwrap());
        let bridge = CctpV2::builder()
            .source_chain(NamedChain::Mainnet)
            .destination_chain(NamedChain::Linea)
            .source_provider(provider.clone())
            .destination_provider(provider)
            .recipient(Address::ZERO)
            .build();

        // V2 uses transaction hash, not message hash
        let test_tx_hash: TxHash = FixedBytes::from([0x12; 32]);
        let url = bridge.create_url(test_tx_hash).unwrap();
        // Format: /v2/messages/{domain}?transactionHash={txHash}
        // Ethereum mainnet domain = 0
        insta::assert_snapshot!(url.as_str(), @"https://iris-api.circle.com/v2/messages/0?transactionHash=0x1212121212121212121212121212121212121212121212121212121212121212");
    }

    #[test]
    fn test_v2_messages_url_format_sepolia() {
        let provider =
            ProviderBuilder::new().connect_http("http://localhost:8545".parse().unwrap());
        let bridge = CctpV2::builder()
            .source_chain(NamedChain::Sepolia)
            .destination_chain(NamedChain::Linea)
            .source_provider(provider.clone())
            .destination_provider(provider)
            .recipient(Address::ZERO)
            .build();

        // V2 uses transaction hash, not message hash
        let test_tx_hash: TxHash = FixedBytes::from([0x12; 32]);
        let url = bridge.create_url(test_tx_hash).unwrap();
        // Format: /v2/messages/{domain}?transactionHash={txHash}
        // Sepolia domain = 0 (same as mainnet Ethereum)
        insta::assert_snapshot!(url.as_str(), @"https://iris-api-sandbox.circle.com/v2/messages/0?transactionHash=0x1212121212121212121212121212121212121212121212121212121212121212");
    }

    #[test]
    fn test_v2_transfer_fees_url_format_mainnet() {
        let provider =
            ProviderBuilder::new().connect_http("http://localhost:8545".parse().unwrap());
        let bridge = CctpV2::builder()
            .source_chain(NamedChain::Mainnet)
            .destination_chain(NamedChain::Linea)
            .source_provider(provider.clone())
            .destination_provider(provider)
            .recipient(Address::ZERO)
            .build();

        let url = bridge.create_transfer_fees_url().unwrap();
        insta::assert_snapshot!(url.as_str(), @"https://iris-api.circle.com/v2/burn/USDC/fees/0/11");
    }

    #[test]
    fn test_v2_transfer_fees_url_format_testnet() {
        let provider =
            ProviderBuilder::new().connect_http("http://localhost:8545".parse().unwrap());
        let bridge = CctpV2::builder()
            .source_chain(NamedChain::Sepolia)
            .destination_chain(NamedChain::BaseSepolia)
            .source_provider(provider.clone())
            .destination_provider(provider)
            .recipient(Address::ZERO)
            .build();

        let url = bridge.create_transfer_fees_url().unwrap();
        insta::assert_snapshot!(url.as_str(), @"https://iris-api-sandbox.circle.com/v2/burn/USDC/fees/0/6");
    }

    #[test]
    fn test_v2_fast_transfer_flag() {
        let provider =
            ProviderBuilder::new().connect_http("http://localhost:8545".parse().unwrap());

        // Standard transfer (default)
        let standard = CctpV2::builder()
            .source_chain(NamedChain::Mainnet)
            .destination_chain(NamedChain::Linea)
            .source_provider(provider.clone())
            .destination_provider(provider.clone())
            .recipient(Address::ZERO)
            .build();

        assert!(!standard.is_fast_transfer());
        assert_eq!(standard.finality_threshold(), FinalityThreshold::Standard);
        assert!(!standard.supports_fast_transfer());

        // Fast transfer
        let fast = CctpV2::builder()
            .source_chain(NamedChain::Mainnet)
            .destination_chain(NamedChain::Linea)
            .source_provider(provider.clone())
            .destination_provider(provider)
            .recipient(Address::ZERO)
            .transfer_mode(TransferMode::Fast {
                max_fee: U256::ZERO,
            })
            .build();

        assert!(fast.is_fast_transfer());
        assert_eq!(fast.finality_threshold(), FinalityThreshold::Fast);
        assert!(fast.supports_fast_transfer());
    }

    #[test]
    fn test_v2_hooks_support() {
        let provider =
            ProviderBuilder::new().connect_http("http://localhost:8545".parse().unwrap());

        // Without hooks
        let no_hooks = CctpV2::builder()
            .source_chain(NamedChain::Mainnet)
            .destination_chain(NamedChain::Linea)
            .source_provider(provider.clone())
            .destination_provider(provider.clone())
            .recipient(Address::ZERO)
            .build();

        assert!(!no_hooks.supports_hooks());
        assert!(no_hooks.hook_data().is_none());

        // With hooks
        let hook_data = Bytes::from(vec![1, 2, 3, 4]);
        let with_hooks = CctpV2::builder()
            .source_chain(NamedChain::Mainnet)
            .destination_chain(NamedChain::Linea)
            .source_provider(provider.clone())
            .destination_provider(provider)
            .recipient(Address::ZERO)
            .transfer_mode(TransferMode::StandardWithHook {
                hook_data: hook_data.clone(),
            })
            .build();

        assert!(with_hooks.supports_hooks());
        assert_eq!(with_hooks.hook_data(), Some(&hook_data));
    }

    #[test]
    fn test_v2_max_fee() {
        let provider =
            ProviderBuilder::new().connect_http("http://localhost:8545".parse().unwrap());
        let max_fee = U256::from(1000);

        let bridge = CctpV2::builder()
            .source_chain(NamedChain::Mainnet)
            .destination_chain(NamedChain::Linea)
            .source_provider(provider.clone())
            .destination_provider(provider)
            .recipient(Address::ZERO)
            .transfer_mode(TransferMode::Fast { max_fee })
            .build();

        assert_eq!(bridge.max_fee(), Some(max_fee));
    }

    #[test]
    fn test_v2_unified_addresses() {
        // All v2 mainnet chains should have the same addresses
        let linea_tm = NamedChain::Linea.token_messenger_v2_address().unwrap();
        let sonic_tm = NamedChain::Sonic.token_messenger_v2_address().unwrap();
        let mainnet_tm = NamedChain::Mainnet.token_messenger_v2_address().unwrap();

        assert_eq!(linea_tm, sonic_tm);
        assert_eq!(linea_tm, mainnet_tm);

        let linea_mt = NamedChain::Linea.message_transmitter_v2_address().unwrap();
        let sonic_mt = NamedChain::Sonic.message_transmitter_v2_address().unwrap();
        let mainnet_mt = NamedChain::Mainnet
            .message_transmitter_v2_address()
            .unwrap();

        assert_eq!(linea_mt, sonic_mt);
        assert_eq!(linea_mt, mainnet_mt);
    }

    #[test]
    fn test_v2_builder_pattern() {
        let provider =
            ProviderBuilder::new().connect_http("http://localhost:8545".parse().unwrap());

        // Build with all options
        let bridge = CctpV2::builder()
            .source_chain(NamedChain::Mainnet)
            .destination_chain(NamedChain::Linea)
            .source_provider(provider.clone())
            .destination_provider(provider)
            .recipient(Address::ZERO)
            .transfer_mode(TransferMode::FastWithHook {
                max_fee: U256::from(500),
                hook_data: Bytes::from(vec![1, 2, 3]),
            })
            .build();

        assert_eq!(bridge.source_chain(), &NamedChain::Mainnet);
        assert_eq!(bridge.destination_chain(), &NamedChain::Linea);
        assert_eq!(bridge.recipient(), &Address::ZERO);
        assert!(bridge.is_fast_transfer());
        assert_eq!(bridge.max_fee(), Some(U256::from(500)));
        assert!(bridge.hook_data().is_some());
    }

    #[test]
    fn test_v2_from_route_builder_populates_chains() {
        let provider =
            ProviderBuilder::new().connect_http("http://localhost:8545".parse().unwrap());
        let route = CctpV2Route::new(NamedChain::Mainnet, NamedChain::Linea).unwrap();

        let bridge = CctpV2::from_route(route)
            .source_provider(provider.clone())
            .destination_provider(provider)
            .recipient(Address::ZERO)
            .transfer_mode(TransferMode::Fast {
                max_fee: U256::from(500),
            })
            .build();

        assert_eq!(bridge.source_chain(), &NamedChain::Mainnet);
        assert_eq!(bridge.destination_chain(), &NamedChain::Linea);
        assert_eq!(bridge.recipient(), &Address::ZERO);
        assert!(bridge.is_fast_transfer());
        assert_eq!(bridge.max_fee(), Some(U256::from(500)));
    }

    // Integration tests for transfer flow logic

    #[test]
    fn test_v2_contract_method_selection_standard() {
        let provider =
            ProviderBuilder::new().connect_http("http://localhost:8545".parse().unwrap());

        // Standard transfer should use basic depositForBurn
        let bridge = CctpV2::builder()
            .source_chain(NamedChain::Mainnet)
            .destination_chain(NamedChain::Linea)
            .source_provider(provider.clone())
            .destination_provider(provider)
            .recipient(Address::ZERO)
            .build();

        // Verify configuration for standard transfer
        assert!(!bridge.is_fast_transfer());
        assert!(bridge.hook_data().is_none());
        assert_eq!(bridge.finality_threshold(), FinalityThreshold::Standard);
        assert_eq!(bridge.finality_threshold().as_u32(), 2000);
    }

    #[test]
    fn test_v2_contract_method_selection_fast() {
        let provider =
            ProviderBuilder::new().connect_http("http://localhost:8545".parse().unwrap());

        // Fast transfer should use depositForBurnFast
        let bridge = CctpV2::builder()
            .source_chain(NamedChain::Mainnet)
            .destination_chain(NamedChain::Linea)
            .source_provider(provider.clone())
            .destination_provider(provider)
            .recipient(Address::ZERO)
            .transfer_mode(TransferMode::Fast {
                max_fee: U256::from(1000),
            })
            .build();

        // Verify configuration for fast transfer
        assert!(bridge.is_fast_transfer());
        assert!(bridge.hook_data().is_none());
        assert_eq!(bridge.finality_threshold(), FinalityThreshold::Fast);
        assert_eq!(bridge.finality_threshold().as_u32(), 1000);
        assert_eq!(bridge.max_fee(), Some(U256::from(1000)));
    }

    #[test]
    fn test_v2_contract_method_selection_hooks() {
        let provider =
            ProviderBuilder::new().connect_http("http://localhost:8545".parse().unwrap());
        let hook_data = Bytes::from(vec![1, 2, 3, 4]);

        // With hooks should use depositForBurnWithHook
        let bridge = CctpV2::builder()
            .source_chain(NamedChain::Mainnet)
            .destination_chain(NamedChain::Linea)
            .source_provider(provider.clone())
            .destination_provider(provider)
            .recipient(Address::ZERO)
            .transfer_mode(TransferMode::StandardWithHook {
                hook_data: hook_data.clone(),
            })
            .build();

        // Verify configuration for hooks transfer
        assert!(!bridge.is_fast_transfer());
        assert_eq!(bridge.hook_data(), Some(&hook_data));
        assert_eq!(bridge.finality_threshold(), FinalityThreshold::Standard);
    }

    #[test]
    fn test_v2_fast_with_hook_uses_fast_finality_and_fee() {
        let provider =
            ProviderBuilder::new().connect_http("http://localhost:8545".parse().unwrap());
        let hook_data = Bytes::from(vec![1, 2, 3, 4]);

        // FastWithHook combines fast finality with hook data and a fee cap.
        // Previously the bridge silently fell back to standard finality with
        // zero fee while still reporting fast — see issue #218.
        let bridge = CctpV2::builder()
            .source_chain(NamedChain::Mainnet)
            .destination_chain(NamedChain::Linea)
            .source_provider(provider.clone())
            .destination_provider(provider)
            .recipient(Address::ZERO)
            .transfer_mode(TransferMode::FastWithHook {
                max_fee: U256::from(1000),
                hook_data: hook_data.clone(),
            })
            .build();

        assert!(bridge.is_fast_transfer());
        assert_eq!(bridge.hook_data(), Some(&hook_data));
        assert_eq!(bridge.finality_threshold(), FinalityThreshold::Fast);
        assert_eq!(bridge.max_fee(), Some(U256::from(1000)));
        assert!(matches!(
            bridge.transfer_mode(),
            TransferMode::FastWithHook { .. }
        ));
    }

    #[test]
    fn test_v2_fast_with_hook_calldata_carries_fast_finality_and_max_fee() {
        use crate::contracts::v2::TokenMessengerV2;
        use alloy_sol_types::SolCall;

        let provider =
            ProviderBuilder::new().connect_http("http://localhost:8545".parse().unwrap());
        let hook_data = Bytes::from(vec![0xde, 0xad]);
        let max_fee = U256::from(1000);

        // Issue #218 was an accessor-vs-wire divergence: the bridge reported fast
        // finality while the on-chain call carried standard finality and zero fee.
        // Pin the fix to the wire by decoding the calldata the bridge would send
        // and asserting `minFinalityThreshold` and `maxFee` directly.
        let bridge = CctpV2::builder()
            .source_chain(NamedChain::Mainnet)
            .destination_chain(NamedChain::Linea)
            .source_provider(provider.clone())
            .destination_provider(provider.clone())
            .recipient(Address::ZERO)
            .transfer_mode(TransferMode::FastWithHook {
                max_fee,
                hook_data: hook_data.clone(),
            })
            .build();

        let from = Address::repeat_byte(0xaa);
        let token_address = Address::repeat_byte(0xbb);
        let amount = U256::from(1_000_000_u64);
        let destination_domain = bridge.destination_domain_id().unwrap();
        let token_messenger_address = bridge.source_chain().token_messenger_v2_address().unwrap();
        let token_messenger = TokenMessengerV2Contract::new(token_messenger_address, provider);

        // Pull wire values from `bridge.transfer_mode()` — the same source `burn()`
        // uses (`src/bridge/v2.rs:591-592`). A future refactor that drops either
        // accessor must break this test before it can ship a wrong wire shape.
        let mode = bridge.transfer_mode();
        let mode_max_fee = mode.max_fee();
        let mode_finality_threshold = mode.finality_threshold().as_u32();
        let mode_hook_data = mode
            .hook_data()
            .expect("FastWithHook carries hook data")
            .clone();

        let tx_request = token_messenger.deposit_for_burn_with_hooks_transaction(
            from,
            *bridge.recipient(),
            destination_domain,
            token_address,
            amount,
            mode_max_fee,
            mode_finality_threshold,
            mode_hook_data,
        );

        let calldata = tx_request
            .input
            .input()
            .expect("transaction request carries calldata");

        let decoded = TokenMessengerV2::depositForBurnWithHookCall::abi_decode(calldata)
            .expect("calldata decodes as depositForBurnWithHook");

        assert_eq!(decoded.minFinalityThreshold, 1000);
        assert_eq!(decoded.maxFee, max_fee);
        assert_eq!(decoded.amount, amount);
        assert_eq!(decoded.destinationDomain, destination_domain.as_u32());
        assert_eq!(decoded.hookData, hook_data);
    }

    #[rstest]
    #[case(NamedChain::Mainnet, NamedChain::Linea)]
    #[case(NamedChain::Arbitrum, NamedChain::Sonic)]
    #[case(NamedChain::Base, NamedChain::Sei)]
    #[case(NamedChain::Sepolia, NamedChain::BaseSepolia)]
    fn test_v2_fast_transfer_chain_support(
        #[case] source: NamedChain,
        #[case] destination: NamedChain,
    ) {
        let provider =
            ProviderBuilder::new().connect_http("http://localhost:8545".parse().unwrap());

        // The source is Fast-capable; destinations may be Fast N/A because
        // capability is directional and only constrains burn submission.
        let bridge = CctpV2::builder()
            .source_chain(source)
            .destination_chain(destination)
            .source_provider(provider.clone())
            .destination_provider(provider)
            .recipient(Address::ZERO)
            .transfer_mode(TransferMode::Fast {
                max_fee: U256::ZERO,
            })
            .build();

        assert!(bridge.supports_fast_transfer());
        assert_eq!(bridge.finality_threshold(), FinalityThreshold::Fast);
    }

    #[test]
    fn test_v2_domain_id_resolution() {
        let provider =
            ProviderBuilder::new().connect_http("http://localhost:8545".parse().unwrap());

        let bridge = CctpV2::builder()
            .source_chain(NamedChain::Mainnet)
            .destination_chain(NamedChain::Linea)
            .source_provider(provider.clone())
            .destination_provider(provider)
            .recipient(Address::ZERO)
            .build();

        // Verify domain IDs are correctly resolved
        let source_domain = bridge.source_chain().cctp_v2_domain_id().unwrap();
        let dest_domain = bridge.destination_domain_id().unwrap();

        assert_eq!(source_domain, DomainId::Ethereum);
        assert_eq!(dest_domain, DomainId::Linea);
        assert_eq!(source_domain.as_u32(), 0);
        assert_eq!(dest_domain.as_u32(), 11);
    }

    #[test]
    fn test_v2_contract_address_resolution() {
        let provider =
            ProviderBuilder::new().connect_http("http://localhost:8545".parse().unwrap());

        let bridge = CctpV2::builder()
            .source_chain(NamedChain::Mainnet)
            .destination_chain(NamedChain::Linea)
            .source_provider(provider.clone())
            .destination_provider(provider)
            .recipient(Address::ZERO)
            .build();

        // Verify contract addresses are correctly resolved
        let token_messenger = bridge.token_messenger_v2_contract().unwrap();
        let message_transmitter = bridge.message_transmitter_v2_contract().unwrap();

        // Mainnet v2 addresses (unified across all v2 chains)
        assert_eq!(
            token_messenger,
            "0x28b5a0e9C621a5BadaA536219b3a228C8168cf5d"
                .parse::<Address>()
                .unwrap()
        );
        assert_eq!(
            message_transmitter,
            "0x81D40F21F12A8F0E3252Bccb954D722d4c464B64"
                .parse::<Address>()
                .unwrap()
        );
    }

    #[test]
    fn test_v2_api_url_construction() {
        let provider =
            ProviderBuilder::new().connect_http("http://localhost:8545".parse().unwrap());

        // Mainnet should use production API
        let mainnet_bridge = CctpV2::builder()
            .source_chain(NamedChain::Mainnet)
            .destination_chain(NamedChain::Linea)
            .source_provider(provider.clone())
            .destination_provider(provider.clone())
            .recipient(Address::ZERO)
            .build();

        let test_tx_hash: TxHash = FixedBytes::from([0xab; 32]);
        let query = format!("transactionHash={test_tx_hash}");
        let mainnet_url = mainnet_bridge.create_url(test_tx_hash).unwrap();
        assert_eq!(mainnet_url.scheme(), "https");
        assert_eq!(mainnet_url.host_str(), Some("iris-api.circle.com"));
        assert_eq!(mainnet_url.path(), "/v2/messages/0");
        assert_eq!(mainnet_url.query(), Some(query.as_str()));

        // Testnet should use sandbox API
        let testnet_bridge = CctpV2::builder()
            .source_chain(NamedChain::Sepolia)
            .destination_chain(NamedChain::BaseSepolia)
            .source_provider(provider.clone())
            .destination_provider(provider)
            .recipient(Address::ZERO)
            .build();

        let testnet_url = testnet_bridge.create_url(test_tx_hash).unwrap();
        assert_eq!(testnet_url.scheme(), "https");
        assert_eq!(testnet_url.host_str(), Some("iris-api-sandbox.circle.com"));
        assert_eq!(testnet_url.path(), "/v2/messages/0");
        assert_eq!(testnet_url.query(), Some(query.as_str()));
    }

    #[test]
    fn test_v2_finality_threshold_mapping() {
        let provider =
            ProviderBuilder::new().connect_http("http://localhost:8545".parse().unwrap());

        // Standard transfer
        let standard = CctpV2::builder()
            .source_chain(NamedChain::Mainnet)
            .destination_chain(NamedChain::Linea)
            .source_provider(provider.clone())
            .destination_provider(provider.clone())
            .recipient(Address::ZERO)
            .build();

        assert_eq!(standard.finality_threshold(), FinalityThreshold::Standard);
        assert_eq!(standard.finality_threshold().as_u32(), 2000);
        assert!(standard.finality_threshold().is_standard());
        assert!(!standard.finality_threshold().is_fast());

        // Fast transfer
        let fast = CctpV2::builder()
            .source_chain(NamedChain::Mainnet)
            .destination_chain(NamedChain::Linea)
            .source_provider(provider.clone())
            .destination_provider(provider)
            .recipient(Address::ZERO)
            .transfer_mode(TransferMode::Fast {
                max_fee: U256::ZERO,
            })
            .build();

        assert_eq!(fast.finality_threshold(), FinalityThreshold::Fast);
        assert_eq!(fast.finality_threshold().as_u32(), 1000);
        assert!(!fast.finality_threshold().is_standard());
        assert!(fast.finality_threshold().is_fast());
    }

    #[rstest]
    #[case(NamedChain::Mainnet, NamedChain::Linea)]
    #[case(NamedChain::Arbitrum, NamedChain::Sonic)]
    #[case(NamedChain::Base, NamedChain::Sei)]
    #[case(NamedChain::Optimism, NamedChain::Polygon)]
    fn test_v2_cross_chain_integration(
        #[case] source: NamedChain,
        #[case] destination: NamedChain,
    ) {
        let provider =
            ProviderBuilder::new().connect_http("http://localhost:8545".parse().unwrap());

        // Verify we can create a bridge for any valid v2 chain pair
        let bridge = CctpV2::builder()
            .source_chain(source)
            .destination_chain(destination)
            .source_provider(provider.clone())
            .destination_provider(provider)
            .recipient(Address::ZERO)
            .build();

        // All should resolve successfully
        assert!(bridge.source_chain().cctp_v2_domain_id().is_ok());
        assert!(bridge.destination_domain_id().is_ok());
        assert!(bridge.token_messenger_v2_contract().is_ok());
        assert!(bridge.message_transmitter_v2_contract().is_ok());

        // All mainnet chains should have the same v2 contract addresses
        if !source.is_testnet() && !destination.is_testnet() {
            let token_messenger = bridge.token_messenger_v2_contract().unwrap();
            let message_transmitter = bridge.message_transmitter_v2_contract().unwrap();

            assert_eq!(
                token_messenger,
                "0x28b5a0e9C621a5BadaA536219b3a228C8168cf5d"
                    .parse::<Address>()
                    .unwrap()
            );
            assert_eq!(
                message_transmitter,
                "0x81D40F21F12A8F0E3252Bccb954D722d4c464B64"
                    .parse::<Address>()
                    .unwrap()
            );
        }
    }

    #[test]
    fn test_v2_error_handling_unsupported_chain() {
        // Try to get v2 addresses for a chain that doesn't support v2
        let result = NamedChain::Moonbeam.token_messenger_v2_address();
        assert!(result.is_err());

        let result = NamedChain::Moonbeam.message_transmitter_v2_address();
        assert!(result.is_err());

        let result = NamedChain::Moonbeam.cctp_v2_domain_id();
        assert!(result.is_err());
    }

    #[test]
    fn test_v2_recipient_address_validation() {
        let provider =
            ProviderBuilder::new().connect_http("http://localhost:8545".parse().unwrap());
        let recipient = "0x742d35Cc6634C0532925a3b844Bc9e7595f8fA0d"
            .parse::<Address>()
            .unwrap();

        let bridge = CctpV2::builder()
            .source_chain(NamedChain::Mainnet)
            .destination_chain(NamedChain::Linea)
            .source_provider(provider.clone())
            .destination_provider(provider)
            .recipient(recipient)
            .build();

        assert_eq!(bridge.recipient(), &recipient);
    }

    #[test]
    fn test_v2_max_fee_defaults() {
        let provider =
            ProviderBuilder::new().connect_http("http://localhost:8545".parse().unwrap());

        // Fast with zero max_fee — still reports Some(ZERO) because the mode is fast.
        // Standard modes report None.
        let zero_fee = CctpV2::builder()
            .source_chain(NamedChain::Mainnet)
            .destination_chain(NamedChain::Linea)
            .source_provider(provider.clone())
            .destination_provider(provider.clone())
            .recipient(Address::ZERO)
            .transfer_mode(TransferMode::Fast {
                max_fee: U256::ZERO,
            })
            .build();

        assert_eq!(zero_fee.max_fee(), Some(U256::ZERO));

        // Legacy Standard modes have no explicit fee cap.
        let standard = CctpV2::builder()
            .source_chain(NamedChain::Mainnet)
            .destination_chain(NamedChain::Linea)
            .source_provider(provider.clone())
            .destination_provider(provider.clone())
            .recipient(Address::ZERO)
            .build();
        assert_eq!(standard.max_fee(), None);

        let standard_with_fee = CctpV2::builder()
            .source_chain(NamedChain::Sei)
            .destination_chain(NamedChain::Base)
            .source_provider(provider.clone())
            .destination_provider(provider.clone())
            .recipient(Address::ZERO)
            .transfer_mode(TransferMode::StandardWithFee {
                max_fee: U256::from(42),
            })
            .build();
        assert_eq!(standard_with_fee.max_fee(), Some(U256::from(42)));

        // With max_fee specified
        let with_fee = CctpV2::builder()
            .source_chain(NamedChain::Mainnet)
            .destination_chain(NamedChain::Linea)
            .source_provider(provider.clone())
            .destination_provider(provider)
            .recipient(Address::ZERO)
            .transfer_mode(TransferMode::Fast {
                max_fee: U256::from(500),
            })
            .build();

        assert_eq!(with_fee.max_fee(), Some(U256::from(500)));
    }

    #[test]
    fn test_v2_hooks_data_validation() {
        let provider =
            ProviderBuilder::new().connect_http("http://localhost:8545".parse().unwrap());
        let hook_data = Bytes::from(vec![0xde, 0xad, 0xbe, 0xef]);

        let bridge = CctpV2::builder()
            .source_chain(NamedChain::Mainnet)
            .destination_chain(NamedChain::Linea)
            .source_provider(provider.clone())
            .destination_provider(provider)
            .recipient(Address::ZERO)
            .transfer_mode(TransferMode::StandardWithHook {
                hook_data: hook_data.clone(),
            })
            .build();

        assert_eq!(bridge.hook_data(), Some(&hook_data));
        assert_eq!(bridge.hook_data().unwrap().len(), 4);
        assert_eq!(bridge.hook_data().unwrap()[0], 0xde);
    }

    mod select_v2_attestation {
        //! Unit coverage for the multi-message selection in
        //! [`super::super::select_v2_attestation`] (issue #213).
        //!
        //! V2 polling used to read `messages.first()` and act on that one
        //! entry's status, so a complete attestation sitting behind a
        //! pending or failed sibling was either ignored or treated as a
        //! whole-transaction failure. These tests pin the array-wide
        //! precedence: a usable complete message wins over anything, a
        //! pending sibling keeps polling alive, and only an all-failed
        //! response fails.
        use super::super::{select_v2_attestation, V2AttestationOutcome};
        use super::*;
        use crate::protocol::enum_strategy;
        use proptest::prelude::*;
        use proptest::test_runner::{Config as ProptestConfig, FileFailurePersistence, RngSeed};

        #[derive(Clone, Copy, Debug, PartialEq, Eq)]
        enum OutcomeClass {
            Ready,
            Pending,
            Malformed,
            Failed,
            Empty,
        }

        fn property_config() -> ProptestConfig {
            ProptestConfig {
                cases: 512,
                rng_seed: RngSeed::Fixed(0xA77E_57A7_53E1_0001),
                failure_persistence: Some(Box::new(FileFailurePersistence::WithSource(
                    "regressions",
                ))),
                ..ProptestConfig::default()
            }
        }

        fn raw_payload_strategy() -> impl Strategy<Value = Option<Bytes>> {
            prop_oneof![
                Just(None),
                Just(Some(Bytes::new())),
                prop::collection::vec(any::<u8>(), 1..65)
                    .prop_map(|bytes| Some(Bytes::from(bytes))),
            ]
        }

        fn raw_message_strategy() -> impl Strategy<Value = V2Message> {
            (
                enum_strategy::<AttestationStatus>(),
                raw_payload_strategy(),
                raw_payload_strategy(),
            )
                .prop_map(|(status, message, attestation)| V2Message {
                    status,
                    message,
                    attestation,
                })
        }

        fn outcome_class(outcome: &V2AttestationOutcome) -> OutcomeClass {
            match outcome {
                V2AttestationOutcome::Ready { .. } => OutcomeClass::Ready,
                V2AttestationOutcome::Pending => OutcomeClass::Pending,
                V2AttestationOutcome::Malformed(_) => OutcomeClass::Malformed,
                V2AttestationOutcome::Failed => OutcomeClass::Failed,
                V2AttestationOutcome::Empty => OutcomeClass::Empty,
            }
        }

        fn expected_class(states: &[AttestationState<V2Attestation>]) -> OutcomeClass {
            if states
                .iter()
                .any(|state| matches!(state, AttestationState::Ready(_)))
            {
                OutcomeClass::Ready
            } else if states
                .iter()
                .any(|state| matches!(state, AttestationState::Pending))
            {
                OutcomeClass::Pending
            } else if states
                .iter()
                .any(|state| matches!(state, AttestationState::Malformed(_)))
            {
                OutcomeClass::Malformed
            } else if states
                .iter()
                .any(|state| matches!(state, AttestationState::Failed))
            {
                OutcomeClass::Failed
            } else {
                OutcomeClass::Empty
            }
        }

        proptest! {
            #![proptest_config(property_config())]

            #[test]
            fn arbitrary_sibling_lists_follow_documented_precedence(
                raw_messages in prop::collection::vec(raw_message_strategy(), 0..13),
            ) {
                let states = raw_messages
                    .into_iter()
                    .map(V2Message::into_state)
                    .collect::<Vec<_>>();
                let expected = expected_class(&states);
                let actual = select_v2_attestation(&states);

                prop_assert_eq!(outcome_class(&actual), expected);

                match actual {
                    V2AttestationOutcome::Ready { message, attestation } => {
                        let first_ready = states.iter().find_map(|state| match state {
                            AttestationState::Ready(ready) => Some(ready),
                            _ => None,
                        }).expect("ready class requires a ready sibling");
                        prop_assert_eq!(message.as_slice(), first_ready.message.as_slice());
                        prop_assert_eq!(
                            attestation.as_slice(),
                            first_ready.attestation.as_slice()
                        );
                    }
                    V2AttestationOutcome::Malformed(kind) => {
                        let first_kind = states.iter().find_map(|state| match state {
                            AttestationState::Malformed(kind) => Some(*kind),
                            _ => None,
                        }).expect("malformed class requires a malformed sibling");
                        prop_assert_eq!(kind, first_kind);
                    }
                    V2AttestationOutcome::Pending
                    | V2AttestationOutcome::Failed
                    | V2AttestationOutcome::Empty => {}
                }
            }

            #[test]
            fn sibling_reordering_preserves_the_operational_outcome_class(
                raw_messages in prop::collection::vec(raw_message_strategy(), 0..13),
                rotation in any::<usize>(),
            ) {
                let states = raw_messages
                    .into_iter()
                    .map(V2Message::into_state)
                    .collect::<Vec<_>>();
                let original_class = outcome_class(&select_v2_attestation(&states));

                let mut reversed = states.clone();
                reversed.reverse();
                prop_assert_eq!(
                    outcome_class(&select_v2_attestation(&reversed)),
                    original_class,
                );

                if !states.is_empty() {
                    let mut rotated = states.clone();
                    let len = rotated.len();
                    rotated.rotate_left(rotation % len);
                    prop_assert_eq!(
                        outcome_class(&select_v2_attestation(&rotated)),
                        original_class,
                    );
                }
            }
        }

        fn message(
            status: AttestationStatus,
            message: Option<&[u8]>,
            attestation: Option<&[u8]>,
        ) -> AttestationState<V2Attestation> {
            V2Message {
                status,
                message: message.map(Bytes::copy_from_slice),
                attestation: attestation.map(Bytes::copy_from_slice),
            }
            .into_state()
        }

        fn complete(msg: &[u8], attestation: &[u8]) -> AttestationState<V2Attestation> {
            message(AttestationStatus::Complete, Some(msg), Some(attestation))
        }

        #[test]
        fn empty_array_keeps_polling() {
            assert_eq!(select_v2_attestation(&[]), V2AttestationOutcome::Empty);
        }

        #[test]
        fn single_complete_message_is_ready() {
            let messages = vec![complete(&[0xde, 0xad], &[0xbe, 0xef])];
            assert_eq!(
                select_v2_attestation(&messages),
                V2AttestationOutcome::Ready {
                    message: vec![0xde, 0xad],
                    attestation: vec![0xbe, 0xef],
                }
            );
        }

        #[test]
        fn complete_behind_pending_is_selected() {
            // The defect: the first entry is pending, the usable attestation
            // sits second. The old `messages.first()` path would have slept
            // and kept polling forever even though data was already present.
            let messages = vec![
                message(AttestationStatus::Pending, None, None),
                complete(&[0x01, 0x02], &[0x03, 0x04]),
            ];
            assert_eq!(
                select_v2_attestation(&messages),
                V2AttestationOutcome::Ready {
                    message: vec![0x01, 0x02],
                    attestation: vec![0x03, 0x04],
                }
            );
        }

        #[test]
        fn complete_behind_failed_is_selected() {
            // The defect's other half: a failed first entry would have failed
            // the whole transaction even though a sibling completed.
            let messages = vec![
                message(AttestationStatus::Failed, None, None),
                complete(&[0xaa], &[0xbb]),
            ];
            assert_eq!(
                select_v2_attestation(&messages),
                V2AttestationOutcome::Ready {
                    message: vec![0xaa],
                    attestation: vec![0xbb],
                }
            );
        }

        #[test]
        fn first_complete_message_wins_when_several_are_ready() {
            let messages = vec![complete(&[0x11], &[0x22]), complete(&[0x33], &[0x44])];
            assert_eq!(
                select_v2_attestation(&messages),
                V2AttestationOutcome::Ready {
                    message: vec![0x11],
                    attestation: vec![0x22],
                }
            );
        }

        #[test]
        fn pending_sibling_outranks_failed_when_none_complete() {
            // A failed message must not end the transaction while a sibling
            // is still pending and might yet complete on a later poll.
            let messages = vec![
                message(AttestationStatus::Failed, None, None),
                message(AttestationStatus::PendingConfirmations, None, None),
            ];
            assert_eq!(
                select_v2_attestation(&messages),
                V2AttestationOutcome::Pending
            );
        }

        #[test]
        fn all_failed_fails() {
            let messages = vec![
                message(AttestationStatus::Failed, None, None),
                message(AttestationStatus::Failed, None, None),
            ];
            assert_eq!(
                select_v2_attestation(&messages),
                V2AttestationOutcome::Failed
            );
        }

        #[test]
        fn complete_missing_attestation_reports_attestation_missing() {
            // No pending sibling, so the malformed complete is surfaced rather
            // than masked — attestation is checked before message.
            let messages = vec![message(
                AttestationStatus::Complete,
                Some(&[0xde, 0xad]),
                None,
            )];
            assert_eq!(
                select_v2_attestation(&messages),
                V2AttestationOutcome::Malformed(AttestationFailureKind::AttestationMissing)
            );
        }

        #[test]
        fn complete_missing_message_reports_message_missing() {
            let messages = vec![message(
                AttestationStatus::Complete,
                None,
                Some(&[0xbe, 0xef]),
            )];
            assert_eq!(
                select_v2_attestation(&messages),
                V2AttestationOutcome::Malformed(AttestationFailureKind::MessageMissing)
            );
        }

        #[test]
        fn complete_empty_attestation_reports_attestation_empty() {
            let messages = vec![message(
                AttestationStatus::Complete,
                Some(&[0xde, 0xad]),
                Some(&[]),
            )];
            assert_eq!(
                select_v2_attestation(&messages),
                V2AttestationOutcome::Malformed(AttestationFailureKind::AttestationEmpty)
            );
        }

        #[test]
        fn pending_with_attestation_is_malformed() {
            let messages = vec![message(
                AttestationStatus::Pending,
                None,
                Some(&[0xbe, 0xef]),
            )];
            assert_eq!(
                select_v2_attestation(&messages),
                V2AttestationOutcome::Malformed(AttestationFailureKind::UnexpectedAttestation)
            );
        }

        #[test]
        fn pending_outranks_malformed_complete() {
            // A complete-but-empty entry alongside a pending one keeps polling:
            // the pending message may resolve into a usable attestation.
            let messages = vec![
                message(AttestationStatus::Complete, None, None),
                message(AttestationStatus::Pending, None, None),
            ];
            assert_eq!(
                select_v2_attestation(&messages),
                V2AttestationOutcome::Pending
            );
        }
    }

    mod lifecycle_model_correspondence {
        //! Replays the Lean lifecycle slice against the production Iris
        //! selector. The high-level state machine is intentionally not copied
        //! into runtime Rust; this test pins the decision boundary that
        //! `get_attestation` actually executes.
        use super::*;

        const MODEL_FIXTURES: &str = include_str!("../../tests/fixtures/lean/cctp_v2_vectors.json");

        #[derive(serde::Deserialize)]
        struct ModelFixtures {
            lifecycle_transition_vectors: Vec<LifecycleTransitionVector>,
            attestation_selection_vectors: Vec<AttestationSelectionVector>,
        }

        #[derive(serde::Deserialize)]
        struct LifecycleTransitionVector {
            state: String,
            event: String,
            next_state: Option<String>,
        }

        #[derive(serde::Deserialize)]
        struct AttestationSelectionVector {
            entries: Vec<AttestationEntryVector>,
            expected: String,
        }

        #[derive(serde::Deserialize, serde::Serialize)]
        struct AttestationEntryVector {
            status: String,
            has_message: bool,
            has_attestation: bool,
        }

        fn status(name: &str) -> AttestationStatus {
            match name {
                "complete" => AttestationStatus::Complete,
                "pending" => AttestationStatus::Pending,
                "pending_confirmations" => AttestationStatus::PendingConfirmations,
                "failed" => AttestationStatus::Failed,
                other => panic!("unknown modeled attestation status: {other}"),
            }
        }

        fn production_entry(entry: &AttestationEntryVector) -> AttestationState<V2Attestation> {
            V2Message {
                status: status(&entry.status),
                message: entry.has_message.then(|| Bytes::from_static(&[0x11])),
                attestation: entry.has_attestation.then(|| Bytes::from_static(&[0x22])),
            }
            .into_state()
        }

        fn outcome_name(outcome: &V2AttestationOutcome) -> &'static str {
            match outcome {
                V2AttestationOutcome::Ready { .. } => "ready",
                V2AttestationOutcome::Pending => "pending",
                V2AttestationOutcome::Malformed(kind) => match kind {
                    AttestationFailureKind::AttestationMissing => "attestation_missing",
                    AttestationFailureKind::AttestationEmpty => "attestation_empty",
                    AttestationFailureKind::MessageMissing => "message_missing",
                    AttestationFailureKind::MessageEmpty => "message_empty",
                    AttestationFailureKind::UnexpectedAttestation => "unexpected_attestation",
                    AttestationFailureKind::UnexpectedMessage => "unexpected_message",
                    AttestationFailureKind::ApiReportedFailed => "failed",
                },
                V2AttestationOutcome::Failed => "failed",
                V2AttestationOutcome::Empty => "empty",
            }
        }

        #[test]
        fn generated_state_event_matrix_is_exhaustive() {
            let fixtures: ModelFixtures =
                serde_json::from_str(MODEL_FIXTURES).expect("Lean lifecycle fixtures parse");
            assert_eq!(
                fixtures.lifecycle_transition_vectors.len(),
                11 * 13,
                "every modeled state/event pair must have a verdict"
            );

            let unique_pairs = fixtures
                .lifecycle_transition_vectors
                .iter()
                .map(|vector| (&vector.state, &vector.event))
                .collect::<std::collections::HashSet<_>>();
            assert_eq!(unique_pairs.len(), 11 * 13);
            assert!(fixtures
                .lifecycle_transition_vectors
                .iter()
                .any(|vector| vector.next_state.as_deref() == Some("mint_submitted")));
            assert!(fixtures
                .lifecycle_transition_vectors
                .iter()
                .any(|vector| vector.next_state.as_deref() == Some("already_relayed")));
        }

        #[test]
        fn iris_selection_matches_lean_model() {
            let fixtures: ModelFixtures =
                serde_json::from_str(MODEL_FIXTURES).expect("Lean lifecycle fixtures parse");
            assert_eq!(
                fixtures.attestation_selection_vectors.len(),
                1 + 16 + 16 * 16,
                "empty, every singleton, and every ordered pair must be covered"
            );

            for vector in &fixtures.attestation_selection_vectors {
                let messages = vector
                    .entries
                    .iter()
                    .map(production_entry)
                    .collect::<Vec<_>>();
                let outcome = select_v2_attestation(&messages);
                assert_eq!(
                    outcome_name(&outcome),
                    vector.expected,
                    "Lean/Rust selection drift for {}",
                    serde_json::to_string(&vector.entries)
                        .unwrap_or_else(|_| "<unprintable scenario>".to_string())
                );

                if let V2AttestationOutcome::Ready {
                    message,
                    attestation,
                } = outcome
                {
                    assert_eq!(message, vec![0x11]);
                    assert_eq!(attestation, vec![0x22]);
                }
            }
        }
    }

    mod mint_if_needed_lifecycle {
        //! Deterministic RPC-level coverage of the permissionless relay race.
        //! These tests execute `is_message_received` and `mint_if_needed`, not
        //! a test-only copy of their branches.
        use super::*;
        use crate::contracts::v2::MessageTransmitterV2;
        use alloy_json_rpc::{
            ErrorPayload, RequestPacket, Response, ResponsePacket, ResponsePayload, RpcError,
        };
        use alloy_provider::ProviderBuilder;
        use alloy_rpc_client::RpcClient;
        use alloy_rpc_types::TransactionRequest;
        use alloy_sol_types::SolCall;
        use alloy_transport::mock::Asserter;
        use serde_json::value::to_raw_value;
        use std::num::{NonZeroU32, NonZeroU64};
        use std::sync::{Arc, Mutex};
        use std::task::{Context, Poll};
        use tower::Service;

        include!("../../tests/fixtures/attested_v2.rs");

        const NONCE: FixedBytes<32> = alloy_primitives::b256!(
            "000102030405060708090a0b0c0d0e0f101112131415161718191a1b1c1d1e1f"
        );

        #[derive(Clone, Copy, Debug)]
        enum Scenario {
            AlreadyReceived,
            ReceivedAfterFirstRead,
            NeverReceived,
            ReceiptFails,
            DelayedReceipt,
            ReceiptStalls,
            InvalidPreflight(U256),
            InvalidRecheck(U256),
            MintSucceeds,
            RelayerWinsRace,
            SenderNonceUsed,
            MisleadingRpcData,
            MisleadingLocalError,
            RecheckFails,
            RecheckStalls,
            MintFails,
        }

        type RecordedMethods = Arc<Mutex<Vec<String>>>;
        type MockBridge = CctpV2<alloy_provider::RootProvider<Ethereum>>;

        #[derive(Clone)]
        struct LifecycleTransport {
            scenario: Scenario,
            methods: RecordedMethods,
        }

        impl LifecycleTransport {
            fn new(scenario: Scenario) -> Self {
                Self {
                    scenario,
                    methods: Arc::new(Mutex::new(Vec::new())),
                }
            }
        }

        impl Service<RequestPacket> for LifecycleTransport {
            type Response = ResponsePacket;
            type Error = alloy_transport::TransportError;
            type Future = alloy_transport::TransportFut<'static>;

            fn poll_ready(
                &mut self,
                _cx: &mut Context<'_>,
            ) -> Poll<std::result::Result<(), Self::Error>> {
                Poll::Ready(Ok(()))
            }

            fn call(&mut self, req: RequestPacket) -> Self::Future {
                let scenario = self.scenario;
                let methods = self.methods.clone();
                Box::pin(async move {
                    let RequestPacket::Single(req) = req else {
                        panic!("lifecycle methods do not issue batch requests");
                    };
                    let id = req.id().clone();
                    let method = req.method();
                    let (after_send, call_number) = {
                        let mut methods = methods.lock().expect("captured-method mutex");
                        let sent = methods.last().is_some_and(|m| m == "eth_sendTransaction");
                        methods.push(method.to_owned());
                        (sent, methods.len())
                    };

                    if method == "eth_sendTransaction" {
                        let (tx,): (TransactionRequest,) =
                            serde_json::from_str(req.params().unwrap().get()).unwrap();
                        assert_eq!(
                            tx.to,
                            Some(crate::CCTP_V2_MESSAGE_TRANSMITTER_MAINNET.into())
                        );
                        assert_eq!(tx.from, Some(Address::repeat_byte(0xaa)));
                        let expected = MessageTransmitterV2::receiveMessageCall {
                            message: Bytes::copy_from_slice(&ATTESTED_MESSAGE),
                            attestation: Bytes::from(vec![0x22; 65]),
                        };
                        assert_eq!(tx.input.input().unwrap().as_ref(), expected.abi_encode());
                    }

                    let payload = match method {
                        "eth_call" => {
                            let (tx, _): (TransactionRequest, serde::de::IgnoredAny) =
                                serde_json::from_str(req.params().unwrap().get()).unwrap();
                            assert_eq!(
                                tx.to,
                                Some(crate::CCTP_V2_MESSAGE_TRANSMITTER_MAINNET.into())
                            );
                            let expected = MessageTransmitterV2::usedNoncesCall(NONCE);
                            assert_eq!(tx.input.input().unwrap().as_ref(), expected.abi_encode());
                            let value = match (scenario, after_send) {
                                (Scenario::DelayedReceipt, _) => {
                                    sleep(Duration::from_secs(2)).await;
                                    U256::ONE
                                }
                                (Scenario::ReceiptStalls, _) | (Scenario::RecheckStalls, true) => {
                                    return std::future::pending().await
                                }
                                (Scenario::ReceivedAfterFirstRead, _) if call_number > 1 => {
                                    U256::ONE
                                }
                                (Scenario::ReceiptFails, _) | (Scenario::RecheckFails, true) => {
                                    return Err(RpcError::local_usage_str("receipt check failed"));
                                }
                                (Scenario::InvalidPreflight(status), false)
                                | (Scenario::InvalidRecheck(status), true) => status,
                                (Scenario::AlreadyReceived, _)
                                | (Scenario::RelayerWinsRace, true) => U256::ONE,
                                _ => U256::ZERO,
                            };
                            ResponsePayload::Success(
                                to_raw_value(&FixedBytes::<32>::from(value)).unwrap(),
                            )
                        }
                        "eth_sendTransaction" => match scenario {
                            Scenario::MintSucceeds => ResponsePayload::Success(
                                to_raw_value(&TxHash::repeat_byte(0x01)).unwrap(),
                            ),
                            Scenario::RelayerWinsRace => ResponsePayload::Failure(ErrorPayload {
                                code: 3,
                                message: "execution reverted: nonce already used".into(),
                                data: None,
                            }),
                            Scenario::SenderNonceUsed
                            | Scenario::InvalidRecheck(_)
                            | Scenario::RecheckFails
                            | Scenario::RecheckStalls => ResponsePayload::Failure(ErrorPayload {
                                code: -32000,
                                message: "sender account nonce already used".into(),
                                data: None,
                            }),
                            Scenario::MisleadingRpcData => ResponsePayload::Failure(ErrorPayload {
                                code: -32001,
                                message: "transaction rejected".into(),
                                data: Some(to_raw_value("request already processed").unwrap()),
                            }),
                            Scenario::MisleadingLocalError => {
                                return Err(RpcError::local_usage_str("request already processed"));
                            }
                            Scenario::MintFails => ResponsePayload::Failure(ErrorPayload {
                                code: 3,
                                message: "execution reverted: invalid attestation".into(),
                                data: None,
                            }),
                            Scenario::AlreadyReceived
                            | Scenario::ReceivedAfterFirstRead
                            | Scenario::NeverReceived
                            | Scenario::ReceiptFails
                            | Scenario::DelayedReceipt
                            | Scenario::ReceiptStalls
                            | Scenario::InvalidPreflight(_) => {
                                panic!("only an unused nonce permits a mint")
                            }
                        },
                        other => panic!("unexpected lifecycle RPC method: {other}"),
                    };

                    Ok(ResponsePacket::Single(Response { id, payload }))
                })
            }
        }

        fn bridge(scenario: Scenario) -> (MockBridge, RecordedMethods) {
            bridge_on_route(
                scenario,
                NamedChain::Mainnet,
                NamedChain::Linea,
                TransferMode::Standard,
                Asserter::new(),
            )
        }

        fn bridge_on_route(
            scenario: Scenario,
            source_chain: NamedChain,
            destination_chain: NamedChain,
            mode: TransferMode,
            source_rpc: Asserter,
        ) -> (MockBridge, RecordedMethods) {
            let transport = LifecycleTransport::new(scenario);
            let methods = transport.methods.clone();
            let destination = ProviderBuilder::new()
                .disable_recommended_fillers()
                .connect_client(RpcClient::new(transport, true));
            let source = ProviderBuilder::new()
                .disable_recommended_fillers()
                .connect_mocked_client(source_rpc);
            let bridge = CctpV2::builder()
                .source_chain(source_chain)
                .destination_chain(destination_chain)
                .transfer_mode(mode)
                .source_provider(source)
                .destination_provider(destination)
                .recipient(Address::ZERO)
                .build();
            (bridge, methods)
        }

        async fn run(scenario: Scenario) -> (Result<MintResult>, Vec<String>) {
            let (bridge, methods) = bridge(scenario);
            let result = bridge
                .mint_if_needed(
                    ATTESTED_MESSAGE.to_vec(),
                    vec![0x22; 65],
                    Address::repeat_byte(0xaa),
                )
                .await;
            let methods = methods.lock().expect("captured-method mutex").clone();
            (result, methods)
        }

        async fn run_with_recheck(scenario: Scenario) -> Result<MintResult> {
            let (result, methods) = run(scenario).await;
            assert_eq!(methods, ["eth_call", "eth_sendTransaction", "eth_call"]);
            result
        }

        #[tokio::test]
        async fn receipt_and_polling_use_the_attested_nonce() {
            assert_ne!(NONCE, alloy_primitives::keccak256(ATTESTED_MESSAGE));
            let (bridge, methods) = bridge(Scenario::AlreadyReceived);
            assert!(bridge.is_message_received(&ATTESTED_MESSAGE).await.unwrap());
            bridge
                .wait_for_receive(
                    &ATTESTED_MESSAGE,
                    Some(PollingConfig::try_new(1, 1).unwrap()),
                )
                .await
                .unwrap();
            assert_eq!(*methods.lock().unwrap(), ["eth_call", "eth_call"]);
        }

        async fn check_receipt_wait(
            wait: impl std::future::Future<Output = Result<()>>,
            methods: RecordedMethods,
            reads: usize,
            seconds: u64,
        ) -> Result<()> {
            let start = tokio::time::Instant::now();
            let result = tokio::time::timeout(Duration::from_secs(seconds + 1), wait)
                .await
                .expect("receipt wait exceeded the expected schedule");
            assert_eq!(start.elapsed(), Duration::from_secs(seconds));
            assert_eq!(*methods.lock().unwrap(), vec!["eth_call"; reads]);
            result
        }

        #[rstest]
        #[case::hyperevm_to_ethereum(
            NamedChain::Hyperliquid,
            NamedChain::Mainnet,
            TransferMode::Standard
        )]
        #[case::base_to_ethereum(NamedChain::Base, NamedChain::Mainnet, TransferMode::Fast { max_fee: U256::ONE })]
        #[case::ethereum_to_linea(NamedChain::Mainnet, NamedChain::Linea, TransferMode::Standard)]
        #[case::ethereum_to_arc(NamedChain::Mainnet, NamedChain::Arc, TransferMode::Standard)]
        #[case::ethereum_to_base(NamedChain::Mainnet, NamedChain::Base, TransferMode::Fast { max_fee: U256::ONE })]
        #[tokio::test(start_paused = true)]
        async fn receipt_defaults_are_independent_of_finality(
            #[case] source: NamedChain,
            #[case] destination: NamedChain,
            #[case] mode: TransferMode,
            #[values(
                Scenario::AlreadyReceived,
                Scenario::ReceivedAfterFirstRead,
                Scenario::NeverReceived,
                Scenario::ReceiptFails
            )]
            scenario: Scenario,
        ) {
            let source_rpc = Asserter::new();
            let (bridge, methods) =
                bridge_on_route(scenario, source, destination, mode, source_rpc.clone());

            let mut message = ATTESTED_MESSAGE;
            let domain =
                |chain: NamedChain| chain.cctp_v2_domain_id().unwrap().as_u32().to_be_bytes();
            message[4..8].copy_from_slice(&domain(source));
            message[8..12].copy_from_slice(&domain(destination));
            let finality = bridge
                .transfer_mode
                .finality_threshold()
                .as_u32()
                .to_be_bytes();
            message[140..144].copy_from_slice(&finality);
            message[144..148].copy_from_slice(&finality);

            let wait = bridge.wait_for_receive_with_policy(&message, ReceiptPolling::Default);
            match scenario {
                Scenario::AlreadyReceived => check_receipt_wait(wait, methods, 1, 0).await.unwrap(),
                Scenario::ReceivedAfterFirstRead => {
                    check_receipt_wait(wait, methods, 2, 5).await.unwrap()
                }
                Scenario::NeverReceived => assert!(matches!(
                    check_receipt_wait(wait, methods, 60, 300).await,
                    Err(CctpError::ReceiveTimeout)
                )),
                Scenario::ReceiptFails => assert!(matches!(
                    check_receipt_wait(wait, methods, 1, 0).await,
                    Err(CctpError::Contract(_))
                )),
                _ => unreachable!("only receipt cases are parameterized"),
            }
            assert!(source_rpc.requests().is_empty());
        }

        #[derive(Clone, Copy, Debug)]
        enum WaitApi {
            Named,
            Optional,
        }

        #[rstest]
        #[case::defaults(ReceiptPolling::Default, 60, 300)]
        #[case::attempts_only(ReceiptPolling::MaxAttempts(NonZeroU32::new(1).unwrap()), 1, 5)]
        #[case::interval_only(ReceiptPolling::IntervalSecs(NonZeroU64::new(7).unwrap()), 60, 420)]
        #[case::both(ReceiptPolling::Custom(PollingConfig::try_new(3, 1).unwrap()), 3, 3)]
        #[case::attestation_preset(ReceiptPolling::Custom(PollingConfig::default()), 30, 1_800)]
        #[case::legacy_ethereum(ReceiptPolling::Custom(PollingConfig::try_new(60, 1_140).unwrap()), 60, 68_400)]
        #[tokio::test(start_paused = true)]
        async fn returns_receive_timeout_when_polling_exhausts(
            #[case] policy: ReceiptPolling,
            #[case] expected_reads: usize,
            #[case] seconds: u64,
            #[values(WaitApi::Named, WaitApi::Optional)] api: WaitApi,
        ) {
            let (bridge, methods) = bridge(Scenario::NeverReceived);
            let config = policy.resolve();
            assert_eq!(config.total_timeout_secs(), seconds);
            let wait = async {
                match api {
                    WaitApi::Named => {
                        bridge
                            .wait_for_receive_with_policy(&ATTESTED_MESSAGE, policy)
                            .await
                    }
                    WaitApi::Optional => {
                        let explicit = (policy != ReceiptPolling::Default).then_some(config);
                        bridge.wait_for_receive(&ATTESTED_MESSAGE, explicit).await
                    }
                }
            };
            // v9 sleeps after every unused reply, including the last one.
            let result = check_receipt_wait(wait, methods, expected_reads, seconds).await;
            assert!(matches!(result, Err(CctpError::ReceiveTimeout)));
        }

        #[tokio::test(start_paused = true)]
        async fn receipt_can_arrive_after_the_interval_budget() {
            let (bridge, methods) = bridge(Scenario::DelayedReceipt);
            let config = PollingConfig::try_new(1, 1).unwrap();
            let wait = bridge.wait_for_receive(&ATTESTED_MESSAGE, Some(config));
            check_receipt_wait(wait, methods, 1, 2)
                .await
                .expect("the first read succeeds after two seconds");
        }

        #[tokio::test(start_paused = true)]
        async fn caller_deadline_interrupts_a_pending_receipt_read() {
            let (bridge, methods) = bridge(Scenario::ReceiptStalls);
            let config = PollingConfig::try_new(1, 1).unwrap();
            let start = tokio::time::Instant::now();
            let result = tokio::time::timeout(
                Duration::from_secs(2),
                bridge.wait_for_receive(&ATTESTED_MESSAGE, Some(config)),
            )
            .await;
            result.expect_err("a pending read cannot exhaust the SDK attempt budget");
            assert_eq!(start.elapsed(), Duration::from_secs(2));
            assert_eq!(*methods.lock().unwrap(), ["eth_call"]);
        }

        #[rstest]
        #[case::unexpected(U256::from(2))]
        #[case::max(U256::MAX)]
        #[tokio::test(start_paused = true)]
        async fn unexpected_status_stops_reads_polling_and_mint(#[case] status: U256) {
            let scenario = Scenario::InvalidPreflight(status);
            let (bridge, methods) = bridge(scenario);
            let direct = bridge.is_message_received(&ATTESTED_MESSAGE).await;
            assert_eq!(*methods.lock().unwrap(), ["eth_call"]);
            let poll = bridge
                .wait_for_receive(
                    &ATTESTED_MESSAGE,
                    Some(PollingConfig::try_new(3, 1).unwrap()),
                )
                .await;
            assert_eq!(*methods.lock().unwrap(), ["eth_call"; 2]);
            let (mint, methods) = run(scenario).await;
            assert_eq!(methods, ["eth_call"]);
            for error in [direct.unwrap_err(), poll.unwrap_err(), mint.unwrap_err()] {
                assert!(
                    matches!(error, CctpError::UnexpectedNonceStatus { status: actual } if actual == status)
                );
            }
        }

        async fn rejected_before_rpc(message: &[u8], destination: NamedChain) -> [CctpError; 4] {
            // Record both providers. A nonce lookup would falsely confirm receipt.
            let (mut bridge, methods) = bridge(Scenario::AlreadyReceived);
            bridge.destination_chain = destination;
            bridge.source_provider = bridge.destination_provider.clone();
            let errors = [
                bridge.is_message_received(message).await.unwrap_err(),
                bridge.wait_for_receive(message, None).await.unwrap_err(),
                bridge
                    .mint_if_needed(message.to_vec(), vec![0x22; 65], Address::ZERO)
                    .await
                    .unwrap_err(),
                bridge
                    .mint(message.to_vec(), vec![0x22; 65], Address::ZERO)
                    .await
                    .unwrap_err(),
            ];
            assert!(methods.lock().unwrap().is_empty());
            errors
        }

        #[rstest]
        #[case::base_message(NamedChain::Linea, DomainId::Linea, DomainId::Base)]
        #[case::linea_message(NamedChain::Base, DomainId::Base, DomainId::Linea)]
        #[tokio::test]
        async fn wrong_destination_fails_before_any_rpc(
            #[case] chain: NamedChain,
            #[case] expected: DomainId,
            #[case] actual: DomainId,
        ) {
            let mut message = ATTESTED_MESSAGE;
            message[8..12].copy_from_slice(&actual.as_u32().to_be_bytes());
            for error in rejected_before_rpc(&message, chain).await {
                assert!(matches!(error, CctpError::DestinationDomainMismatch {
                    expected: configured, actual: encoded
                } if configured == expected && encoded == actual));
            }
        }

        #[tokio::test]
        async fn truncated_burn_body_fails_before_rpc_even_with_a_valid_nonce() {
            let message = &ATTESTED_MESSAGE[..crate::MessageHeader::SIZE];
            for destination in [NamedChain::Linea, NamedChain::Base] {
                for error in rejected_before_rpc(message, destination).await {
                    assert!(matches!(
                        error,
                        CctpError::InvalidV2Message(crate::ParseMessageError::BurnBodyTooShort {
                            actual: 0
                        })
                    ));
                }
            }
        }

        #[tokio::test]
        async fn placeholder_nonce_is_rejected_before_destination_mismatch() {
            let mut event = ATTESTED_MESSAGE;
            event[12..44].fill(0);
            for destination in [NamedChain::Linea, NamedChain::Base] {
                for error in rejected_before_rpc(&event, destination).await {
                    assert!(matches!(error, CctpError::PlaceholderNonce));
                }
            }
        }

        #[tokio::test]
        async fn matching_destination_allows_direct_mint_without_a_nonce_read() {
            let (bridge, methods) = bridge(Scenario::MintSucceeds);
            let hash = bridge
                .mint(
                    ATTESTED_MESSAGE.to_vec(),
                    vec![0x22; 65],
                    Address::repeat_byte(0xaa),
                )
                .await
                .unwrap();
            assert_eq!(hash, TxHash::repeat_byte(0x01));
            assert_eq!(*methods.lock().unwrap(), ["eth_sendTransaction"]);
        }

        #[tokio::test]
        async fn pre_received_message_short_circuits_without_mint() {
            let (result, methods) = run(Scenario::AlreadyReceived).await;
            assert_eq!(result.unwrap(), MintResult::AlreadyRelayed);
            assert_eq!(methods, ["eth_call"]);
        }

        #[tokio::test]
        async fn unavailable_preflight_does_not_attempt_mint() {
            let (result, methods) = run(Scenario::ReceiptFails).await;
            assert!(matches!(
                result,
                Err(CctpError::Contract(alloy_contract::Error::TransportError(
                    RpcError::LocalUsageError(_)
                )))
            ));
            assert_eq!(methods, ["eth_call"]);
        }

        #[tokio::test]
        async fn unused_message_submits_mint() {
            let (result, methods) = run(Scenario::MintSucceeds).await;
            assert_eq!(
                result.unwrap(),
                MintResult::Minted(TxHash::repeat_byte(0x01))
            );
            assert_eq!(methods, ["eth_call", "eth_sendTransaction"]);
        }

        #[tokio::test]
        async fn relayer_race_converges_to_already_relayed() {
            let result = run_with_recheck(Scenario::RelayerWinsRace).await;
            assert_eq!(result.unwrap(), MintResult::AlreadyRelayed);
        }

        #[rstest]
        #[case::still_unused(Scenario::SenderNonceUsed)]
        #[case::unexpected(Scenario::InvalidRecheck(U256::from(2)))]
        #[case::max(Scenario::InvalidRecheck(U256::MAX))]
        #[case::recheck_failed(Scenario::RecheckFails)]
        #[case::recheck_stalled(Scenario::RecheckStalls)]
        #[tokio::test(start_paused = true)]
        async fn sender_nonce_error_does_not_confirm_receipt(#[case] scenario: Scenario) {
            // A missing recovery deadline must fail the test instead of hanging it.
            let start = tokio::time::Instant::now();
            let result = tokio::time::timeout(Duration::from_secs(31), run_with_recheck(scenario))
                .await
                .expect("the recheck must finish within the 30-second recovery budget");
            if matches!(scenario, Scenario::RecheckStalls) {
                assert!(start.elapsed() >= Duration::from_secs(30));
            }
            let err = result.expect_err("the CCTP nonce was never observed as used");
            assert!(matches!(err, CctpError::Rpc(RpcError::ErrorResp(payload))
                if payload.code == -32000 && payload.message == "sender account nonce already used"));
        }

        #[tokio::test]
        async fn misleading_rpc_data_preserves_the_send_error() {
            let result = run_with_recheck(Scenario::MisleadingRpcData).await;
            let err = result.expect_err("RPC error data cannot establish receipt");
            assert!(matches!(err, CctpError::Rpc(RpcError::ErrorResp(payload))
                if payload.code == -32001 && payload.message == "transaction rejected"
                    && payload.data.as_ref().unwrap().get() == r#""request already processed""#));
        }

        #[tokio::test]
        async fn misleading_local_error_preserves_the_send_error() {
            let result = run_with_recheck(Scenario::MisleadingLocalError).await;
            let err = result.expect_err("a local error cannot establish receipt");
            assert!(
                matches!(err, CctpError::Rpc(RpcError::LocalUsageError(source))
                if source.to_string() == "request already processed")
            );
        }

        #[tokio::test]
        async fn unrelated_mint_failure_is_propagated() {
            let (result, methods) = run(Scenario::MintFails).await;
            let err = result.expect_err("unrelated mint failures must not become success");
            assert!(!err.is_already_relayed());
            assert_eq!(methods, ["eth_call", "eth_sendTransaction"]);
        }
    }

    mod burn_dispatch_wire {
        //! End-to-end coverage of `CctpV2::burn`'s dispatch arm.
        //!
        //! Issue #229: the existing fast-with-hook wire-shape test
        //! (`test_v2_fast_with_hook_calldata_carries_fast_finality_and_max_fee`)
        //! builds a `TokenMessengerV2Contract` directly and never exercises
        //! the `match &self.transfer_mode` dispatch inside `burn()` itself
        //! (`src/bridge/v2.rs:598-628`). That dispatch was the home of the
        //! issue #218 bug — a future refactor that rewires an arm to the
        //! wrong contract method could silently re-introduce the same
        //! defect with every accessor-level test still green.
        //!
        //! The tests below drive `bridge.burn(amount, from, token).await`
        //! against a capturing in-process JSON-RPC transport, then decode
        //! the captured `eth_sendTransaction` calldata with the same
        //! `sol!`-generated call types the contract uses. Every
        //! `TransferMode` variant is covered, so any rewiring that lands
        //! the wrong call on the wire — `depositForBurn` vs
        //! `depositForBurnWithHook`, fast vs standard finality threshold,
        //! zero vs caller-supplied `max_fee` — has to fail a test here.
        use super::*;
        use alloy_json_rpc::{RequestPacket, Response, ResponsePacket, ResponsePayload};
        use alloy_provider::ProviderBuilder;
        use alloy_rpc_client::RpcClient;
        use alloy_rpc_types::TransactionRequest;
        use alloy_sol_types::SolCall;
        use rstest::rstest;
        use std::sync::{Arc, Mutex};
        use std::task::{Context, Poll};
        use tower::Service;

        use crate::contracts::v2::TokenMessengerV2;

        /// A tower service that records every JSON-RPC request and answers
        /// each with a fixed transaction hash. `burn()` only issues a
        /// single `eth_sendTransaction` once recommended fillers are
        /// disabled, so the captured queue is exactly what hit the wire.
        #[derive(Clone, Default)]
        struct CapturingTransport {
            requests: Arc<Mutex<Vec<alloy_json_rpc::SerializedRequest>>>,
        }

        impl Service<RequestPacket> for CapturingTransport {
            type Response = ResponsePacket;
            type Error = alloy_transport::TransportError;
            type Future = alloy_transport::TransportFut<'static>;

            fn poll_ready(
                &mut self,
                _cx: &mut Context<'_>,
            ) -> Poll<std::result::Result<(), Self::Error>> {
                Poll::Ready(Ok(()))
            }

            fn call(&mut self, req: RequestPacket) -> Self::Future {
                let requests = self.requests.clone();
                Box::pin(async move {
                    let RequestPacket::Single(req) = req else {
                        panic!("burn() does not issue batch requests");
                    };
                    let id = req.id().clone();
                    let is_eth_call = req.method() == "eth_call";
                    requests.lock().expect("captured-request mutex").push(req);
                    let response_json = if is_eth_call {
                        // ABI-encoded uint256(42), returned by getMinFeeAmount.
                        "\"0x000000000000000000000000000000000000000000000000000000000000002a\""
                    } else {
                        // Echo back any well-formed tx hash; `burn()` only
                        // reads it via `pending_tx.tx_hash()` and returns it.
                        "\"0x0101010101010101010101010101010101010101010101010101010101010101\""
                    };
                    let raw = serde_json::value::RawValue::from_string(response_json.to_string())
                        .expect("static tx-hash JSON parses");
                    Ok(ResponsePacket::Single(Response {
                        id,
                        payload: ResponsePayload::Success(raw),
                    }))
                })
            }
        }

        fn build_bridge(
            transfer_mode: TransferMode,
        ) -> (
            CctpV2<alloy_provider::RootProvider<Ethereum>>,
            Arc<Mutex<Vec<alloy_json_rpc::SerializedRequest>>>,
        ) {
            build_bridge_for_route(NamedChain::Mainnet, NamedChain::Linea, transfer_mode)
        }

        fn build_bridge_for_route(
            source_chain: NamedChain,
            destination_chain: NamedChain,
            transfer_mode: TransferMode,
        ) -> (
            CctpV2<alloy_provider::RootProvider<Ethereum>>,
            Arc<Mutex<Vec<alloy_json_rpc::SerializedRequest>>>,
        ) {
            let transport = CapturingTransport::default();
            let captured = transport.requests.clone();
            // `disable_recommended_fillers` keeps the chainId / nonce /
            // gas RPCs from firing, so the only call we observe is the
            // `eth_sendTransaction` that carries the burn calldata —
            // exactly what this test wants to pin.
            let provider = ProviderBuilder::new()
                .disable_recommended_fillers()
                .connect_client(RpcClient::new(transport, true));
            let bridge = CctpV2::builder()
                .source_chain(source_chain)
                .destination_chain(destination_chain)
                .source_provider(provider.clone())
                .destination_provider(provider)
                .recipient(Address::ZERO)
                .transfer_mode(transfer_mode)
                .build();
            (bridge, captured)
        }

        #[derive(Debug, Clone, Copy, PartialEq, Eq)]
        enum ExpectedCall {
            DepositForBurn,
            DepositForBurnWithHook,
        }

        fn forwarding_hook_data() -> crate::ForwardingServiceHookData {
            ForwardingServiceRoute::new(NamedChain::Mainnet, NamedChain::Base)
                .expect("Base supports forwarding")
                .hook_data()
        }

        fn forwarding_hook_bytes() -> Bytes {
            forwarding_hook_data().into_bytes()
        }

        #[rstest]
        #[case::standard(
            TransferMode::Standard,
            ExpectedCall::DepositForBurn,
            2000_u32,
            U256::ZERO,
            None
        )]
        #[case::standard_with_fee(
            TransferMode::StandardWithFee { max_fee: U256::from(42_u64) },
            ExpectedCall::DepositForBurn,
            2000_u32,
            U256::from(42_u64),
            None
        )]
        #[case::fast(
            TransferMode::Fast { max_fee: U256::from(1500_u64) },
            ExpectedCall::DepositForBurn,
            1000_u32,
            U256::from(1500_u64),
            None,
        )]
        #[case::standard_with_hook(
            TransferMode::StandardWithHook { hook_data: Bytes::from_static(&[0xab, 0xcd]) },
            ExpectedCall::DepositForBurnWithHook,
            2000_u32,
            U256::ZERO,
            Some(Bytes::from_static(&[0xab, 0xcd])),
        )]
        #[case::standard_with_fee_and_hook(
            TransferMode::StandardWithFeeAndHook {
                max_fee: U256::from(42_u64),
                hook_data: Bytes::from_static(&[0xca, 0xfe]),
            },
            ExpectedCall::DepositForBurnWithHook,
            2000_u32,
            U256::from(42_u64),
            Some(Bytes::from_static(&[0xca, 0xfe])),
        )]
        #[case::standard_forwarded(
            TransferMode::StandardForwarded {
                max_fee: U256::from(58_843_u64),
                hook_data: forwarding_hook_data(),
            },
            ExpectedCall::DepositForBurnWithHook,
            2000_u32,
            U256::from(58_843_u64),
            Some(forwarding_hook_bytes()),
        )]
        #[case::fast_with_hook(
            TransferMode::FastWithHook {
                max_fee: U256::from(2500_u64),
                hook_data: Bytes::from_static(&[0xde, 0xad, 0xbe, 0xef]),
            },
            ExpectedCall::DepositForBurnWithHook,
            1000_u32,
            U256::from(2500_u64),
            Some(Bytes::from_static(&[0xde, 0xad, 0xbe, 0xef])),
        )]
        #[case::fast_forwarded(
            TransferMode::FastForwarded {
                max_fee: U256::from(58_843_u64),
                hook_data: forwarding_hook_data(),
            },
            ExpectedCall::DepositForBurnWithHook,
            1000_u32,
            U256::from(58_843_u64),
            Some(forwarding_hook_bytes()),
        )]
        #[tokio::test]
        async fn burn_emits_expected_calldata(
            #[case] transfer_mode: TransferMode,
            #[case] expected_call: ExpectedCall,
            #[case] expected_finality_threshold: u32,
            #[case] expected_max_fee: U256,
            #[case] expected_hook_data: Option<Bytes>,
        ) {
            let (bridge, captured) = if transfer_mode.uses_standard_transfer_fee_switch() {
                build_bridge_for_route(NamedChain::Sei, NamedChain::Base, transfer_mode)
            } else {
                build_bridge(transfer_mode)
            };
            let from = Address::repeat_byte(0xaa);
            let token = Address::repeat_byte(0xbb);
            let amount = U256::from(1_000_000_u64);
            let destination_domain = bridge.destination_domain_id().unwrap().as_u32();
            let recipient = *bridge.recipient();

            bridge
                .burn(amount, from, token)
                .await
                .expect("burn submits one eth_sendTransaction to the capturing transport");

            let requests = captured.lock().expect("captured-request mutex");
            assert_eq!(
                requests.len(),
                1,
                "burn() should issue exactly one RPC call when fillers are disabled"
            );
            assert_eq!(requests[0].method(), "eth_sendTransaction");

            let params = requests[0]
                .params()
                .expect("eth_sendTransaction request carries params");
            let (tx_request,): (TransactionRequest,) = serde_json::from_str(params.get())
                .expect("params decode as a single TransactionRequest");

            assert_eq!(
                tx_request.from,
                Some(from),
                "calldata must originate from the address the bridge was asked to burn for"
            );
            let calldata = tx_request
                .input
                .input()
                .expect("transaction request carries calldata");

            // High-level bridge helpers keep `destinationCaller` at zero so
            // any relayer can submit `receiveMessage` on the destination
            // chain. Restricted caller support lives only in the explicitly
            // named direct-contract builders. Pinning zero here makes an
            // accidental bridge-level restriction fail this test instead of
            // stranding funds.
            let expected_destination_caller = Address::ZERO.into_word();

            match expected_call {
                ExpectedCall::DepositForBurn => {
                    let decoded = TokenMessengerV2::depositForBurnCall::abi_decode(calldata)
                        .expect("calldata decodes as depositForBurn");
                    assert_eq!(decoded.amount, amount);
                    assert_eq!(decoded.destinationDomain, destination_domain);
                    assert_eq!(decoded.mintRecipient, recipient.into_word());
                    assert_eq!(decoded.burnToken, token);
                    assert_eq!(decoded.destinationCaller, expected_destination_caller);
                    assert_eq!(decoded.maxFee, expected_max_fee);
                    assert_eq!(decoded.minFinalityThreshold, expected_finality_threshold);
                    assert!(
                        expected_hook_data.is_none(),
                        "no-hook variants must not carry hook data on the wire"
                    );
                }
                ExpectedCall::DepositForBurnWithHook => {
                    let decoded =
                        TokenMessengerV2::depositForBurnWithHookCall::abi_decode(calldata)
                            .expect("calldata decodes as depositForBurnWithHook");
                    assert_eq!(decoded.amount, amount);
                    assert_eq!(decoded.destinationDomain, destination_domain);
                    assert_eq!(decoded.mintRecipient, recipient.into_word());
                    assert_eq!(decoded.burnToken, token);
                    assert_eq!(decoded.destinationCaller, expected_destination_caller);
                    assert_eq!(decoded.maxFee, expected_max_fee);
                    assert_eq!(decoded.minFinalityThreshold, expected_finality_threshold);
                    assert_eq!(
                        decoded.hookData,
                        expected_hook_data.expect("hook variants carry hook data")
                    );
                }
            }
        }

        #[tokio::test]
        async fn fast_burn_rejects_n_a_source_before_rpc() {
            let (bridge, captured) = build_bridge_for_route(
                NamedChain::Avalanche,
                NamedChain::Base,
                TransferMode::Fast {
                    max_fee: U256::from(100_u64),
                },
            );

            assert!(!bridge.supports_fast_transfer());
            let err = bridge
                .burn(
                    U256::from(1_000_000_u64),
                    Address::repeat_byte(0xaa),
                    Address::repeat_byte(0xbb),
                )
                .await
                .expect_err("Avalanche is Fast Transfer N/A as a source");

            assert!(matches!(
                err,
                CctpError::FastTransferUnsupported {
                    source_chain: NamedChain::Avalanche
                }
            ));
            assert!(
                captured.lock().expect("captured-request mutex").is_empty(),
                "unsupported fast burns must fail before eth_sendTransaction"
            );
        }

        #[tokio::test]
        async fn forwarded_burn_rejects_unsupported_destination_before_rpc() {
            let (bridge, captured) = build_bridge_for_route(
                NamedChain::Mainnet,
                NamedChain::Injective,
                TransferMode::StandardForwarded {
                    max_fee: U256::from(58_843_u64),
                    hook_data: forwarding_hook_data(),
                },
            );

            let err = bridge
                .burn(
                    U256::from(10_058_843_u64),
                    Address::repeat_byte(0xaa),
                    Address::repeat_byte(0xbb),
                )
                .await
                .expect_err("Injective is not a Forwarding Service destination");

            assert!(matches!(
                err,
                CctpError::ForwardingServiceUnsupported {
                    destination_chain: NamedChain::Injective
                }
            ));
            assert!(
                captured.lock().expect("captured-request mutex").is_empty(),
                "unsupported forwarded burns must fail before eth_sendTransaction"
            );
        }

        #[tokio::test]
        async fn forwarded_asset_burn_rejects_non_usdc_before_rpc() {
            let (bridge, captured) = build_bridge(TransferMode::StandardForwarded {
                max_fee: U256::from(58_843_u64),
                hook_data: forwarding_hook_data(),
            });

            let err = bridge
                .burn_asset(
                    CctpTransferAsset::Eurc,
                    U256::from(10_058_843_u64),
                    Address::repeat_byte(0xaa),
                )
                .await
                .expect_err("Circle Forwarding Service is modeled for USDC only");

            assert!(matches!(
                err,
                CctpError::ForwardingServiceAssetUnsupported {
                    asset: CctpTransferAsset::Eurc
                }
            ));
            assert!(
                captured.lock().expect("captured-request mutex").is_empty(),
                "non-USDC forwarded burns must fail before eth_sendTransaction"
            );
        }

        #[tokio::test]
        async fn forwarding_fee_cap_must_be_less_than_burn_amount_before_rpc() {
            let (bridge, captured) = build_bridge(TransferMode::StandardForwarded {
                max_fee: U256::from(1_000_000_u64),
                hook_data: forwarding_hook_data(),
            });

            let err = bridge
                .burn(
                    U256::from(1_000_000_u64),
                    Address::repeat_byte(0xaa),
                    Address::repeat_byte(0xbb),
                )
                .await
                .expect_err("forwarding maxFee must leave a positive recipient amount");

            assert!(matches!(
                err,
                CctpError::InvalidAmount(AmountError::ForwardingFeeNotLessThanAmount {
                    max_fee,
                    amount
                }) if max_fee == U256::from(1_000_000_u64)
                    && amount == U256::from(1_000_000_u64)
            ));
            assert!(
                captured.lock().expect("captured-request mutex").is_empty(),
                "invalid forwarding fee caps must fail before eth_sendTransaction"
            );
        }

        #[tokio::test]
        async fn forwarded_transfer_rejects_self_relay_before_burn() {
            let (bridge, captured) = build_bridge(TransferMode::StandardForwarded {
                max_fee: U256::from(58_843_u64),
                hook_data: forwarding_hook_data(),
            });

            let err = bridge
                .transfer(
                    U256::from(10_058_843_u64),
                    Address::repeat_byte(0xaa),
                    Address::repeat_byte(0xbb),
                )
                .await
                .expect_err("Circle, not the SDK, must relay a forwarded transfer");

            assert!(matches!(
                err,
                CctpError::ForwardingServiceSelfRelayUnsupported
            ));
            assert!(
                captured.lock().expect("captured-request mutex").is_empty(),
                "forwarded transfer() must fail before the source burn"
            );
        }

        #[tokio::test]
        async fn standard_fee_burn_rejects_older_deployment_before_rpc() {
            let (bridge, captured) = build_bridge(TransferMode::StandardWithFee {
                max_fee: U256::from(42_u64),
            });

            let err = bridge
                .burn(
                    U256::from(1_000_000_u64),
                    Address::repeat_byte(0xaa),
                    Address::repeat_byte(0xbb),
                )
                .await
                .expect_err("Ethereum does not expose the Standard fee switch");

            assert!(matches!(
                err,
                CctpError::StandardTransferFeeSwitchUnsupported {
                    source_chain: NamedChain::Mainnet
                }
            ));
            assert!(
                captured.lock().expect("captured-request mutex").is_empty(),
                "unsupported Standard fee burns must fail before RPC"
            );
        }

        #[tokio::test]
        async fn standard_fee_cap_must_be_less_than_burn_amount_before_rpc() {
            let (bridge, captured) = build_bridge_for_route(
                NamedChain::Sei,
                NamedChain::Base,
                TransferMode::StandardWithFee {
                    max_fee: U256::from(1_000_000_u64),
                },
            );

            let err = bridge
                .burn(
                    U256::from(1_000_000_u64),
                    Address::repeat_byte(0xaa),
                    Address::repeat_byte(0xbb),
                )
                .await
                .expect_err("the contract requires maxFee < amount");
            assert!(matches!(
                err,
                CctpError::InvalidAmount(
                    AmountError::StandardTransferFeeNotLessThanAmount {
                        max_fee,
                        amount,
                    }
                ) if max_fee == U256::from(1_000_000_u64)
                    && amount == U256::from(1_000_000_u64)
            ));
            assert!(captured.lock().expect("captured-request mutex").is_empty());
        }

        #[tokio::test]
        async fn minimum_standard_fee_query_is_gated_by_source_deployment() {
            let (sei_bridge, captured) =
                build_bridge_for_route(NamedChain::Sei, NamedChain::Base, TransferMode::Standard);
            assert_eq!(
                sei_bridge
                    .get_min_standard_transfer_fee_amount(U256::from(1_000_000_u64))
                    .await
                    .expect("Sei exposes getMinFeeAmount"),
                U256::from(42_u64)
            );
            {
                let requests = captured.lock().expect("captured-request mutex");
                assert_eq!(requests.len(), 1);
                assert_eq!(requests[0].method(), "eth_call");
                let params: serde_json::Value = serde_json::from_str(
                    requests[0].params().expect("eth_call carries params").get(),
                )
                .expect("eth_call params are valid JSON");
                let tx_request: TransactionRequest = serde_json::from_value(
                    params
                        .as_array()
                        .and_then(|values| values.first())
                        .expect("eth_call starts with a transaction request")
                        .clone(),
                )
                .expect("eth_call transaction request decodes");
                let calldata = tx_request
                    .input
                    .input()
                    .expect("getMinFeeAmount call carries calldata");
                let decoded = TokenMessengerV2::getMinFeeAmountCall::abi_decode(calldata)
                    .expect("calldata decodes as getMinFeeAmount");
                assert_eq!(decoded.amount, U256::from(1_000_000_u64));
            }

            let (older_bridge, captured) = build_bridge(TransferMode::Standard);
            let err = older_bridge
                .get_min_standard_transfer_fee_amount(U256::from(1_000_000_u64))
                .await
                .expect_err("older deployments are rejected before eth_call");
            assert!(matches!(
                err,
                CctpError::StandardTransferFeeSwitchUnsupported {
                    source_chain: NamedChain::Mainnet
                }
            ));
            assert!(captured.lock().expect("captured-request mutex").is_empty());
        }

        #[tokio::test]
        async fn standard_burn_remains_available_from_fast_n_a_source() {
            let (bridge, captured) = build_bridge_for_route(
                NamedChain::Avalanche,
                NamedChain::Base,
                TransferMode::Standard,
            );

            bridge
                .burn(
                    U256::from(1_000_000_u64),
                    Address::repeat_byte(0xaa),
                    Address::repeat_byte(0xbb),
                )
                .await
                .expect("standard transfer must remain available from Avalanche");

            assert_eq!(
                captured.lock().expect("captured-request mutex").len(),
                1,
                "standard burn should submit exactly one eth_sendTransaction"
            );
        }

        #[rstest]
        #[case(NamedChain::Mainnet, NamedChain::Base)]
        #[case(NamedChain::Base, NamedChain::Mainnet)]
        #[case(NamedChain::Sepolia, NamedChain::BaseSepolia)]
        #[case(NamedChain::BaseSepolia, NamedChain::Sepolia)]
        #[tokio::test]
        async fn eurc_metadata_never_authorizes_messenger_rpc(
            #[case] source: NamedChain,
            #[case] destination: NamedChain,
        ) {
            let (mut bridge, captured) =
                build_bridge_for_route(source, destination, TransferMode::Standard);
            let iris = wiremock::MockServer::start().await;
            bridge.api_url_override = Some(Url::parse(&iris.uri()).expect("mock Iris URL"));
            let asset = CctpTransferAsset::Eurc;
            let token = bridge
                .source_token_address(asset)
                .expect("source EURC metadata");
            let owner = Address::repeat_byte(0xaa);
            let amount = U256::from(1_000_000);
            assert_ne!(
                token,
                bridge
                    .destination_token_address(asset)
                    .expect("destination EURC metadata")
            );

            let rejected = |result: Result<()>| {
                assert!(
                    matches!(
                        result,
                        Err(CctpError::UnsupportedAssetRoute {
                            asset: CctpTransferAsset::Eurc,
                            source_chain,
                            destination_chain,
                            ..
                        }) if source_chain == source && destination_chain == destination
                    ),
                    "{result:?}"
                );
            };
            rejected(bridge.get_asset_allowance(asset, owner).await.map(drop));
            rejected(bridge.get_allowance(token, owner).await.map(drop));
            rejected(bridge.approve_asset(asset, owner, amount).await.map(drop));
            rejected(bridge.approve(token, owner, amount).await.map(drop));
            rejected(
                bridge
                    .ensure_asset_approval(asset, owner, amount)
                    .await
                    .map(drop),
            );
            rejected(bridge.ensure_approval(token, owner, amount).await.map(drop));
            rejected(bridge.burn_asset(asset, amount, owner).await.map(drop));
            rejected(bridge.burn(amount, owner, token).await.map(drop));
            rejected(bridge.transfer_asset(asset, amount, owner).await.map(drop));
            rejected(bridge.transfer(amount, owner, token).await.map(drop));
            assert!(captured.lock().expect("captured-request mutex").is_empty());
            assert!(iris
                .received_requests()
                .await
                .expect("recorded requests")
                .is_empty());
        }

        #[tokio::test]
        async fn usdc_allowance_and_approval_still_reach_rpc() {
            let (bridge, captured) = build_bridge(TransferMode::Standard);
            let owner = Address::repeat_byte(0xaa);
            let approval = bridge
                .ensure_asset_approval(CctpTransferAsset::Usdc, owner, U256::from(43))
                .await
                .expect("mock allowance is 42");
            assert!(approval.is_some());
            let requests = captured.lock().expect("captured-request mutex");
            assert_eq!(
                requests.iter().map(|r| r.method()).collect::<Vec<_>>(),
                ["eth_call", "eth_sendTransaction"]
            );
        }

        #[tokio::test]
        async fn burn_asset_uses_validated_usdc_token_address() {
            let (bridge, captured) = build_bridge_for_route(
                NamedChain::Mainnet,
                NamedChain::Base,
                TransferMode::Standard,
            );
            let from = Address::repeat_byte(0xaa);
            let amount = U256::from(1_000_000_u64);

            bridge
                .burn_asset(CctpTransferAsset::Usdc, amount, from)
                .await
                .expect("USDC Ethereum -> Base should submit a burn");

            let requests = captured.lock().expect("captured-request mutex");
            assert_eq!(requests.len(), 1);
            let params = requests[0]
                .params()
                .expect("eth_sendTransaction request carries params");
            let (tx_request,): (TransactionRequest,) = serde_json::from_str(params.get())
                .expect("params decode as a single TransactionRequest");
            let calldata = tx_request
                .input
                .input()
                .expect("transaction request carries calldata");
            let decoded = TokenMessengerV2::depositForBurnCall::abi_decode(calldata)
                .expect("calldata decodes as depositForBurn");

            assert_eq!(
                decoded.burnToken,
                CctpTransferAsset::Usdc
                    .v2_bridge_token_address(NamedChain::Mainnet)
                    .expect("Ethereum USDC token address")
            );
            assert_eq!(decoded.destinationDomain, DomainId::Base.as_u32());
        }

        #[tokio::test]
        async fn burn_asset_rejects_unsupported_eurc_route_before_rpc() {
            let (bridge, captured) = build_bridge(TransferMode::Standard);
            let err = bridge
                .burn_asset(
                    CctpTransferAsset::Eurc,
                    U256::from(1_000_000_u64),
                    Address::repeat_byte(0xaa),
                )
                .await
                .expect_err("Ethereum -> Linea is not a modeled EURC route");

            assert!(matches!(
                err,
                CctpError::UnsupportedAssetRoute {
                    asset: CctpTransferAsset::Eurc,
                    source_chain: NamedChain::Mainnet,
                    destination_chain: NamedChain::Linea,
                    ..
                }
            ));
            assert!(
                captured.lock().expect("captured-request mutex").is_empty(),
                "unsupported asset routes must fail before eth_sendTransaction"
            );
        }
    }
}
