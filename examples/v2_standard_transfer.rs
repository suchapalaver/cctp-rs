// SPDX-FileCopyrightText: 2025 Semiotic AI, Inc.
// SPDX-FileCopyrightText: 2027 Joseph Livesey <jlivesey@gmail.com>
//
// SPDX-License-Identifier: Apache-2.0
//! CCTP v2 Standard Transfer Example
//!
//! This example prints the steps of a standard CCTP v2 transfer without sending
//! transactions. Threshold 2000 requests finalized source state before attestation;
//! it does not establish destination execution or finality.
//!
//! Run with: `cargo run --example v2_standard_transfer`

use alloy_chains::NamedChain;
use alloy_primitives::{Address, U256};
use alloy_provider::ProviderBuilder;
use cctp_rs::{CctpError, CctpV2, CctpV2Bridge, PollingConfig};
use std::str::FromStr;

#[tokio::main]
async fn main() -> Result<(), CctpError> {
    // Initialize tracing for detailed logging
    tracing_subscriber::fmt::init();

    println!("🌉 CCTP v2 Standard Transfer Example");
    println!("=====================================");
    println!("Bridging USDC from Ethereum Mainnet to Linea\n");

    // Step 1: Set up providers
    println!("1️⃣ Setting up blockchain providers...");
    println!("   Note: Replace with your actual RPC endpoints\n");

    // In production, use your actual RPC endpoints with API keys
    let eth_provider = ProviderBuilder::new().connect_http(
        "https://eth-mainnet.g.alchemy.com/v2/YOUR_API_KEY"
            .parse()
            .unwrap(),
    );

    let linea_provider = ProviderBuilder::new().connect_http(
        "https://linea-mainnet.g.alchemy.com/v2/YOUR_API_KEY"
            .parse()
            .unwrap(),
    );

    // Step 2: Create the CCTP v2 bridge
    println!("2️⃣ Creating CCTP v2 bridge...");

    // Example recipient address (replace with your actual address)
    let recipient = Address::from_str("0x742d35Cc6634C0532925a3b844Bc9e7595f8fA0d")?;

    let bridge = CctpV2Bridge::builder()
        .source_chain(NamedChain::Mainnet)
        .destination_chain(NamedChain::Linea)
        .source_provider(eth_provider)
        .destination_provider(linea_provider)
        .recipient(recipient)
        // Default transfer mode = TransferMode::Standard
        .build();

    println!("   ✅ Bridge created successfully\n");

    // Step 3: Display bridge configuration
    println!("3️⃣ Bridge Configuration:");
    println!("   Source Chain: {}", bridge.source_chain());
    println!("   Destination Chain: {}", bridge.destination_chain());
    println!("   Recipient: {}", bridge.recipient());
    println!("   Transfer Mode: Standard");
    println!(
        "   Source finality threshold: {}",
        bridge.finality_threshold()
    );
    println!(
        "   Average source attestation time: {} seconds\n",
        bridge
            .source_chain()
            .standard_transfer_confirmation_time_seconds()?
    );

    // Step 4: Get v2 contract addresses
    println!("4️⃣ V2 Contract Addresses:");

    let token_messenger = bridge.token_messenger_v2_contract()?;
    let message_transmitter = bridge.message_transmitter_v2_contract()?;

    println!("   Token Messenger: {token_messenger}");
    println!("   Message Transmitter: {message_transmitter}");
    println!("   Note: V2 uses unified addresses across all chains\n");

    // Step 5: Show domain ID information
    println!("5️⃣ Domain IDs:");
    let source_domain = bridge.source_chain().cctp_v2_domain_id()?;
    let dest_domain = bridge.destination_domain_id()?;
    println!(
        "   Source ({}) Domain ID: {}",
        bridge.source_chain(),
        source_domain
    );
    println!(
        "   Destination ({}) Domain ID: {}\n",
        bridge.destination_chain(),
        dest_domain
    );

    // Step 6: Example transfer flow
    println!("6️⃣ Standard Transfer Flow:");
    println!("   This is the high-level flow for a standard v2 transfer:\n");

    // Example amounts for demonstration
    let amount = U256::from(1_000_000); // 1 USDC (6 decimals)
    let _from_address = recipient; // In reality, this is the sender's address
    let _usdc_address = Address::from_str("0xA0b86991c6218b36c1d19D4a2e9Eb0cE3606eB48")?; // Mainnet USDC

    println!("   📝 Step 1: Approve USDC");
    println!("      Amount: {amount} USDC");
    println!("      Spender: {token_messenger} (Token Messenger)");
    println!("      → Call: USDC.approve(tokenMessenger, amount)\n");

    println!("   🔥 Step 2: Burn USDC on source chain");
    println!("      Method: bridge.burn()");
    println!("      → Uses depositForBurn() (standard, zero maxFee by default)");
    println!("      → Finality threshold: 2000 (finalized level)");
    println!("      Code example:");
    println!("      ```rust");
    println!("      let burn_tx = bridge.burn(");
    println!("          U256::from(1_000_000),  // 1 USDC");
    println!("          from_address,");
    println!("          usdc_address,");
    println!("      ).await?;");
    println!("      ```\n");

    println!("   ⏳ Step 3: Wait for attestation");
    println!(
        "      Polling interval: {} seconds (standard)",
        PollingConfig::default().poll_interval_secs()
    );
    println!(
        "      API endpoint: {}",
        bridge.create_url([0u8; 32].into())?.as_str()
    );
    println!("      Code example:");
    println!("      ```rust");
    println!("      // V2 uses tx hash directly (no need to extract message hash first)");
    println!("      let (message, attestation) = bridge");
    println!("          .get_attestation(burn_tx, cctp_rs::PollingConfig::default())");
    println!("          .await?;");
    println!("      ```\n");

    println!("   💰 Step 4: Submit a destination mint if the nonce is unused");
    println!("      Method: bridge.mint_if_needed()");
    println!("      → A returned hash does not establish execution");
    println!("      Code example:");
    println!("      ```rust");
    println!("      let result = bridge.mint_if_needed(message.clone(), attestation, from_address).await?;");
    println!("      if let cctp_rs::MintResult::Minted(tx) = result {{");
    println!("          println!(\"Mint submitted: {{tx}}\");");
    println!("      }}");
    println!("      ```\n");

    println!("   Step 5: Observe receipt using the same canonical message");
    println!("      bridge.wait_for_receive(&message, None).await?;\n");

    // Step 7: Transfer submission example
    println!("7️⃣ Transfer Submission Example:");
    println!("   Burn, fetch attestation, and submit a mint in one call:\n");
    println!("   ```rust");
    println!("   // The mint hash is returned before destination execution is observed.");
    println!("   let (burn_tx, mint_tx) = bridge.transfer(");
    println!("       U256::from(1_000_000),  // 1 USDC");
    println!("       from_address,");
    println!("       usdc_address,");
    println!("   ).await?;");
    println!("   ```\n");

    // Step 8: Key differences from v1
    println!("8️⃣ V2 Standard Transfer vs V1:");
    println!("   ✅ Unified contract addresses across chains");
    println!("   ✅ Explicit source finality threshold (2000 = finalized)");
    println!("   ✅ Support for fast transfers (TransferMode::Fast)");
    println!(
        "   ✅ Support for programmable hooks (TransferMode::StandardWithHook / FastWithHook)"
    );
    println!("   Source finality is separate from destination receipt.\n");

    // Step 9: Best practices
    println!("9️⃣ Best Practices:");
    println!("   📌 Use standard transfers for:");
    println!("      - Large transfers requiring maximum security");
    println!("      - When waiting for source finality is acceptable");
    println!("   📌 Always verify:");
    println!("      - USDC balance before burning");
    println!("      - Gas availability on both chains");
    println!("      - Recipient address is correct");
    println!("   📌 Error handling:");
    println!("      - Check burn transaction confirmation");
    println!("      - Handle attestation timeout gracefully");
    println!("      - Check the mint transaction receipt and observe the canonical nonce\n");

    // Step 10: Testing recommendations
    println!("🔟 Testing on Sepolia:");
    println!("   For testing, use Sepolia testnet:");
    println!("   ```rust");
    println!("   let bridge = CctpV2Bridge::builder()");
    println!("       .source_chain(NamedChain::Sepolia)");
    println!("       .destination_chain(NamedChain::BaseSepolia)");
    println!("       .source_provider(sepolia_provider)");
    println!("       .destination_provider(base_sepolia_provider)");
    println!("       .recipient(recipient)");
    println!("       .build();");
    println!("   ```");
    println!("   Note: Get testnet USDC from Circle's faucet\n");

    println!("✅ Example complete!");
    println!("\n⚠️  Important Notes:");
    println!("   - This example shows configuration only (no actual transactions)");
    println!("   - Replace RPC endpoints with your actual providers");
    println!("   - Test on Sepolia before using mainnet");
    println!("   - Ensure you have sufficient USDC and gas on both chains");
    println!(
        "   - Source attestation time depends on the chain; destination execution is separate"
    );

    Ok(())
}
