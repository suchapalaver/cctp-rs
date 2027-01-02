# Contributing to cctp-rs

Thank you for your interest in contributing to cctp-rs! This guide will help you get started.

## Table of Contents

- [Code of Conduct](#code-of-conduct)
- [Getting Started](#getting-started)
- [Development Setup](#development-setup)
- [Making Changes](#making-changes)
- [Testing](#testing)
- [Code Style](#code-style)
- [Submitting Changes](#submitting-changes)
- [API Compatibility](#api-compatibility)
- [Security](#security)

## Code of Conduct

This project adheres to the highest standards of professional conduct. Please be respectful and constructive in all interactions.

## Getting Started

1. Fork the repository on GitHub
2. Clone your fork locally
3. Create a new branch for your feature/fix
4. Make your changes
5. Test your changes thoroughly
6. Submit a pull request

## Development Setup

### Prerequisites

- Git and Rust. With rustup, the repository selects the development toolchain
  from [rust-toolchain.toml](rust-toolchain.toml). The minimum Rust version for
  library users is 1.94.1, as declared in [Cargo.toml](Cargo.toml).
  CI uses [the Rust setup action](.github/actions/setup-rust/action.yml) to
  override the development pin and verify each requested compiler. To reproduce
  a matrix job locally, use an explicit channel such as
  `cargo +stable clippy --locked --all-targets --all-features -- -D warnings`.
- If you use Nix, run `nix develop` in the checkout for the pinned Rust
  toolchain, native build dependencies and Lean toolchain manager.

### Setup

```bash
# Clone your fork
git clone https://github.com/your-username/cctp-rs.git
cd cctp-rs

# Build and test without a wallet, API key or .env file
cargo build --locked
cargo test --locked --all-features
```

## Making Changes

### Branch Naming

Use descriptive branch names:

- `feature/add-new-chain-support`
- `fix/attestation-timeout-bug`
- `docs/improve-examples`

### Commit Messages

Follow conventional commit format:

- `feat: add support for Polygon chain`
- `fix: resolve attestation polling timeout`
- `docs: improve README examples`
- `test: add integration tests for Base chain`

## Testing

Use the [testing guidelines](testing-guidelines.md) to choose a test for
the behavior you changed. For a bug fix, reproduce the failure before the
fix and keep the smallest useful case as a regression test.

Run the locked suite (including doctests) and compile the examples locally.

```bash
cargo test --locked --all-features
cargo build --locked --all-features --examples
```

Keep default tests independent of live services. The
[README](README.md#testing) covers offline examples, live fee checks and
opt-in funded testnet runs.

## Code Style

### Formatting

```bash
# Format code
cargo fmt

# Check formatting
cargo fmt --check
```

### Linting

```bash
# Run clippy with strict settings
cargo clippy --all-targets --all-features -- -D warnings
```

### Documentation

- Document all public APIs with clear examples
- Use `///` for documentation comments
- Include usage examples in module-level docs
- Keep documentation up-to-date with code changes

### Rust Guidelines

- Follow Rust API guidelines
- Use `Result<T, CctpError>` for error handling
- Prefer explicit error types over `anyhow`
- Use the `?` operator for error propagation
- Follow naming conventions (snake_case for functions, PascalCase for types)

## Submitting Changes

Do not push directly to `main` for routine work. All maintenance, dependency,
documentation, and release-prep changes should go through a branch and pull
request so required reviews and status checks run before merge. Emergency
bypasses should be explicit maintainer actions and should leave an issue or PR
comment describing what was bypassed and why.

Sign your commits before opening the pull request. The repository requires
verified signatures on `main` and allows only squash merges for protected-branch
PRs. Use the GitHub squash merge button or `gh pr merge --squash`; do not use
GitHub rebase merge, because it can recreate commits and lose local GPG
signatures. If an admin override is needed for a maintainer-owned PR, the
override should still use squash merge after required checks pass.

GitHub Actions workflows intentionally pin `ubuntu-24.04` instead of
`ubuntu-latest`. Runner image changes should be reviewed as CI maintenance and
validated across the normal CI, Lean, release, protocol drift, live smoke,
security, and fresh-dependencies workflows.

### Pull Request Process

1. **Update Documentation**: Ensure README, docs, and examples reflect your changes
2. **Add Tests**: Include comprehensive tests for new functionality
3. **Run CI Locally**: Ensure all checks pass
4. **Fill PR Template**: Provide thorough description of changes
5. **Link Issues**: Reference any related issues

### PR Requirements

- [ ] All tests pass
- [ ] Code is properly formatted (`cargo fmt`)
- [ ] No clippy warnings (`cargo clippy`)
- [ ] Documentation is updated
- [ ] Examples work correctly
- [ ] Breaking changes are clearly documented

### Review Process

- PRs require review before merging
- Address reviewer feedback promptly
- Keep PRs focused and reasonably sized
- Squash commits before merging if requested

## API Compatibility

Pull requests run two distinct SemVer checks at different points in the
development lifecycle:

- **Pull request API compatibility** compares the candidate head with its
  actual merge base. It answers whether that pull request alone introduces an
  unintentional public API break. The normal path evaluates the change as a
  compatible minor release regardless of branch-local version edits.
- **Release API compatibility** compares a release candidate with the latest
  published crate. It answers whether the package version permits all public
  API changes accumulated since the last release.

Do not suppress individual `cargo-semver-checks` lints or add permanent
allowlists for intentional breaking work. Instead, describe the break and its
major-release plan in the pull request and ask a maintainer to apply the
`semver-major-approved` label. The pull request check still runs against the
merge base, but evaluates the change as a major release. Remove the label if
the breaking change is removed.

Implicit enum discriminants are part of the API that this check protects. For
example, appending to a non-exhaustive enum preserves the values of existing
variants:

```rust
#[non_exhaustive]
pub enum TransferMode {
    Standard,    // 0
    FastWithHook, // 1 -- unchanged
    Forwarded,   // 2 -- appended safely
}
```

Inserting the new variant changes the value of the existing second variant and
is therefore a breaking change:

```rust
#[non_exhaustive]
pub enum TransferMode {
    Standard,    // 0
    Forwarded,   // 1 -- inserted
    FastWithHook, // 2 -- changed from 1
}
```

Prefer appending variants unless an intentional major-version change has been
reviewed explicitly.

## Chain Support

When adding support for new chains:

1. **Research**: Verify CCTP deployment addresses
2. **Domain IDs**: Confirm correct domain IDs from Circle documentation
3. **Testing**: Test against both mainnet and testnet deployments
4. **Documentation**: Update chain support documentation
5. **Examples**: Add chain to multi-chain examples

### Required Information for New Chains

- Chain name and ID
- CCTP domain ID
- TokenMessenger contract address
- MessageTransmitter contract address
- Average confirmation time
- RPC endpoints for testing

## Security

### Security Guidelines

- Never commit private keys, mnemonics, or API keys
- Validate all user inputs
- Use secure random number generation
- Follow principle of least privilege
- Report security vulnerabilities privately

### Responsible Disclosure

For security vulnerabilities:

1. **Do not** create public issues
2. Email security concerns privately
3. Allow time for fixes before disclosure
4. Follow coordinated disclosure timeline

## CCTP Protocol Knowledge

Contributors should understand:

- [Circle's CCTP documentation](https://developers.circle.com/stablecoins/cctp-protocol)
- Message attestation flow
- Burn and mint mechanism
- Domain ID system
- Contract interaction patterns

## Getting Help

- **GitHub Issues**: For bugs and feature requests
- **GitHub Discussions**: For questions and community support
- **Documentation**: Check existing docs and examples first

## Recognition

Contributors will be recognized in:

- Git commit history
- Release notes for significant contributions
- README contributor section (for major contributions)

Thank you for contributing to cctp-rs! 🚀
