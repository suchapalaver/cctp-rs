# SPDX-FileCopyrightText: 2026 Joseph Livesey <jlivesey@gmail.com>
#
# SPDX-License-Identifier: Apache-2.0

import copy
import unittest

from scripts.check_cctp_protocol_drift import (
    ParseError,
    compare_address_tables,
    compare_capabilities,
    parse_address_tables,
    parse_supported_page,
)


SUPPORTED = """
## Supported blockchains
| Blockchain | Source (Standard transfer) | Source (Fast transfer) | Source (Upfront fees) | Forwarding Service |
| - | - | - | - | - |
| Linea | {capabilities} |
## Domain identifiers
| Domain | Blockchain |
| - | - |
| 11 | Linea |
## Supported tokens
* USDC: Supported on all CCTP domains except BNB Smart Chain
* USYC: Supported only on Ethereum and BNB Smart Chain
## CCTP V1 (Legacy) only
| Blockchain | Domain |
| - | - |
| Noble | 4 |
"""

COMBINED = """
## CCTP
| Blockchain | Domain ID | Standard Transfer | Fast Transfer | Upfront fees | Forwarding Service | CCTP for non-USDC |
| - | - | - | - | - | - | - |
| BNB Smart Chain (USYC only) | 17 | ✅ | N/A | ❌ | ❌ | ❌ |
| Base | 6 | ✅ | ✅ | ✅ | ✅ | ✅ |
### Forwarding Service destinations
Some destinations support standard forwarding only.
### Supported tokens
* USDC: Supported on all CCTP domains except BNB
  Smart Chain
* USYC: Supported only on Ethereum and BNB Smart Chain
### Blockchains supported only by V1
| Blockchain | Domain | Documentation |
| - | - | - |
| Noble | 4 | [Noble](https://example.test) |
### Non-USDC pre-configured tokens
| Token | Symbol | Type | Token ID |
| - | - | - | - |
| Euro Coin | EURC | Custom | 123 |
## Gateway
| Blockchain | Domain ID | USDC |
| - | - | - |
| Other | 99 | ✅ |
"""

CONTRACTS = """
## Mainnet contract addresses
### TokenMessengerV2
| Blockchain | Domain | Address |
| - | - | - |
| **Ethereum** | 0 | [`0x1111111111111111111111111111111111111111`](https://example.test) |
### MessageTransmitterV2
| Blockchain | Domain | Address |
| - | - | - |
| **Ethereum** | 0 | `0x2222222222222222222222222222222222222222` |
## Testnet contract addresses
### TokenMessengerV2
| Blockchain | Domain | Address |
| - | - | - |
| **Ethereum Sepolia** | 0 | `0x3333333333333333333333333333333333333333` |
### MessageTransmitterV2
| Blockchain | Domain | Address |
| - | - | - |
| **Ethereum Sepolia** | 0 | `0x4444444444444444444444444444444444444444` |
"""

USDC = """
## Mainnet
| Blockchain | USDC Mainnet Address |
| - | - |
| Ethereum | `0xAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA` |
## Testnet
| Blockchain | Token Address |
| - | - |
| Ethereum Sepolia | `0xBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBB` |
"""

EURC = """
## Mainnet
| Blockchain Network | Token Address |
| - | - |
| Ethereum | `0xCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCC` |
## Testnet
| Blockchain Network | Token Address |
| - | - |
| Ethereum Sepolia | `0xDDDDDDDDDDDDDDDDDDDDDDDDDDDDDDDDDDDDDDDD` |
"""


class CctpProtocolDriftTests(unittest.TestCase):
    def test_combined_table_is_scoped_to_cctp(self) -> None:
        page = parse_supported_page(COMBINED, "fixture")
        self.assertEqual(page["current_cctp_domain_count"], 2)
        self.assertEqual(page["domains"], [
            {"blockchain": "Base", "domain": 6},
            {"blockchain": "BNB Smart Chain", "domain": 17},
        ])
        self.assertEqual(page["v1_legacy_only_domains"], [
            {"blockchain": "Noble", "domain": 4},
        ])
        self.assertEqual(page["tokens"]["usdc"]["exceptions"], ["BNB Smart Chain"])
        self.assertEqual(set(page["tokens"]), {"usdc", "usyc"})
        base, bnb = page["capabilities"]
        self.assertIs(base["non_usdc_deployment"], True)
        self.assertIs(bnb["non_usdc_deployment"], False)
        self.assertIsNone(bnb["fast_transfer"])

    def test_non_usdc_deployment_drift_is_independent_of_token_support(self) -> None:
        published = parse_supported_page(COMBINED, "fixture")
        snapshot = copy.deepcopy(published["capabilities"])
        snapshot[0]["non_usdc_deployment"] = False
        issues = []
        compare_capabilities(published["capabilities"], snapshot, issues)
        self.assertEqual(issues, [
            "Base non_usdc_deployment changed from not supported to supported"
        ])

    def test_missing_deployment_flag_is_not_treated_as_unsupported(self) -> None:
        rows = parse_supported_page(COMBINED, "fixture")["capabilities"]
        old = copy.deepcopy(rows)
        del old[1]["non_usdc_deployment"]
        issues = []
        compare_capabilities(rows, old, issues)
        self.assertEqual(
            issues, ["BNB Smart Chain non_usdc_deployment changed from missing to not supported"]
        )

    def test_combined_table_rejects_unreviewed_changes(self) -> None:
        for old, new in (
            ("CCTP for non-USDC", "Unknown deployment"),
            ("✅ | ✅ | ✅ | ✅ | ✅", r"✅ | ✅ | ✅ | ✅ | ✅ \*"),
            ("| Base | 6 |", "| Base | unknown |"),
            ("| Base | 6 |", "| Base | 17 |"),
            ("| Base | 6 |", "| BNB Smart Chain | 6 |"),
            ("Blockchains supported only by V1", "Other networks"),
        ):
            with self.subTest(change=new), self.assertRaises(ParseError):
                parse_supported_page(COMBINED.replace(old, new), "fixture")

    def test_asterisk_preserves_standard_forwarding(self) -> None:
        text = SUPPORTED.format(capabilities=r"✅ | ✅ | ✅ | ✅ \*")
        page = parse_supported_page(text, "fixture")
        self.assertIs(page["capabilities"][0]["forwarding_service"], True)

    def test_unreviewed_capability_annotations_are_rejected(self) -> None:
        for row in (
            r"✅ \* | ✅ | ✅ | ✅",
            "✅ | ✅ | ✅ | ✅ (limited)",
            r"✅ | ✅ | ✅ | ❌ \*",
        ):
            with self.subTest(row=row), self.assertRaisesRegex(
                ParseError, "unknown capability value"
            ):
                parse_supported_page(SUPPORTED.format(capabilities=row), "fixture")

    def test_address_tables_are_canonical_and_strip_markdown(self) -> None:
        tables = parse_address_tables(CONTRACTS, USDC, EURC)

        self.assertEqual(
            tables["cctp_v2_token_messenger_mainnet"],
            [
                {
                    "blockchain": "Ethereum",
                    "domain": 0,
                    "address": "0x1111111111111111111111111111111111111111",
                }
            ],
        )
        self.assertEqual(
            tables["usdc_mainnet"][0]["address"],
            "0xaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
        )
        self.assertEqual(
            tables["eurc_testnet"][0]["address"],
            "0xdddddddddddddddddddddddddddddddddddddddd",
        )

    def test_address_table_mismatch_is_reported(self) -> None:
        published = parse_address_tables(CONTRACTS, USDC, EURC)
        snapshot = copy.deepcopy(published)
        snapshot["usdc_mainnet"][0]["address"] = (
            "0xeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeee"
        )
        issues: list[str] = []

        compare_address_tables(published, snapshot, issues)

        self.assertEqual(issues, ["Circle usdc_mainnet address table changed"])

    def test_canton_instrument_identifiers_are_preserved(self) -> None:
        usdc = USDC.replace(
            "## Testnet",
            "| Canton | `InstrumentId.id`: `USDC`  `InstrumentId.admin`: `admin::ABC` |\n"
            "## Testnet",
        )
        tables = parse_address_tables(CONTRACTS, usdc, EURC)
        self.assertEqual(tables["usdc_mainnet"][0], {
            "blockchain": "Canton",
            "address": "InstrumentId.id: USDC InstrumentId.admin: admin::ABC",
        })


if __name__ == "__main__":
    unittest.main()
