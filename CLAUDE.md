# CLAUDE.md

This file provides guidance to Claude Code when working with the carina-provider-aws repository.

## Repository Overview

This is the AWS provider for [Carina](https://github.com/carina-rs/carina), split out as a standalone repository. It depends on carina-core, carina-plugin-sdk, and carina-provider-protocol via git dependencies from the main carina repository. `carina-aws-types` lives in this repository (a local copy, not shared from the main repo).

## Build and Test Commands

Use rustup 1.28.0+ and run `rustup toolchain install`; rustup reads the pinned
toolchain, components, and targets from `rust-toolchain.toml` for local builds and
CI. Keep `.github/wasm-toolchain` equal to its channel for provider-release.

```bash
# Build
cargo build

# Run all tests
cargo test

# Build WASM target
cargo build -p carina-provider-aws --target wasm32-wasip2 --release

# Run clippy (same command as CI; --all-targets covers tests, and
# clippy.toml enforces read-state construction)
cargo clippy --workspace --all-targets -- -D warnings

# Format check
cargo fmt --check
```

### AWS Authentication

Providers read base keys only from `AWS_ACCESS_KEY_ID`, `AWS_SECRET_ACCESS_KEY`
and optional `AWS_SESSION_TOKEN`. The host passes them through declared Optional
secret config attributes: `access_key_id`, `secret_access_key` and `session_token`.
Providers do not use profiles, SSO or a default credential chain. `AWS_PROFILE`
can still select credentials for the S3 state backend. Export keys before running
Carina with `eval "$(aws configure export-credentials --profile <profile> --format env)"`
or run `aws-vault exec <profile> -- carina plan`.
Local `file://` sources need credential consent at `carina init` (prompt,
`--accept-credentials` or `CARINA_ACCEPT_CREDENTIALS`), independently of egress consent.

`AwsCredentialsSource::from_declared_keys` validates the key pair before SDK work.
The shared schema helper declares the three Optional secret attributes.
`AwsSdkConfig` installs a private registering credentials provider on every target.
Each lookup registers the access key ID, secret access key and optional token with
`ProviderDiagnostics::register_secret` before returning signing credentials.
Registration failure returns no credentials. Credentials retain their expiry,
account ID, provider name and properties. This also masks every generation of
provider-level `assume_role` output. Config-secret registration is idempotent.

`carina_aws_types::wasi_http::AwsSdkParts::new(diagnostics).apply(builder)`
installs only the WASI HTTP client, using the plugin SDK's provider-neutral
`send_unregistered` transport core.
The adapter is enabled for `wasm32`, unit tests and `test-utils`, matching the
shared send-phase classification gates.
Native tests inject synthetic credentials and emulator transports through
`AwsSdkConfig::for_test` and exercise the same registration path. Service regions
remain explicit provider configuration, defaulting to `ap-northeast-1`.

## Crate Structure

- **carina-provider-aws**: The AWS provider implementation. Builds as both a native binary and a WASM component.
- **carina-codegen-aws**: Code generator that produces resource definitions from AWS Smithy models.
- **carina-smithy**: Smithy 2.0 JSON AST parser used by the code generator.
- **carina-aws-types**: Shared AWS-specific types, guarded SDK handles, declared-key handling, `AwsCredentialsSource`, and `GuardedAssumeRoleProvider`. This crate lives in this repo; `carina-provider-awscc` consumes it by pinning this repository.

## Dependencies on carina (main repo)

This repository depends on crates from `github.com/carina-rs/carina`:
- `carina-core` — Core types, parser, traits
- `carina-plugin-sdk` — Plugin SDK for building providers
- `carina-provider-protocol` — Protocol definitions for provider communication

These are specified as `git` dependencies in `Cargo.toml`. For local development, you can override them in `.cargo/config.toml`:

```toml
[patch."https://github.com/carina-rs/carina"]
carina-core = { path = "../carina/carina-core" }
carina-plugin-sdk = { path = "../carina/carina-plugin-sdk" }
carina-provider-protocol = { path = "../carina/carina-provider-protocol" }
```

`carina-aws-types` is **not** a main-repo dependency — it is a local crate in
this repository (`carina-provider-aws/Cargo.toml` references it as
`{ path = "../carina-aws-types" }`), so it needs no patch entry.

## AWS SDK Access

`carina-aws-types` owns all direct `aws-sdk-*` and `aws-config` dependencies.
Provider crates must not add either dependency, including in dev or target
sections. Each `aws-sdk-*` dependency is optional and selected by a feature
matching its `sdk` module name, including `cloudcontrol`. No service features are
enabled by default. Enable the services a consumer uses in its `carina-aws-types`
dependency; the provider explicitly enables its twelve services in its normal
dependency. Tests inherit those features; the dev-dependency adds only
`test-utils`. Codegen uses only shared types and enables no services.
`GuardedAssumeRoleProvider` and `AssumeRoleFailure` require `sts`; S3 Express
protection requires `s3`. Features select whole services and never change their
construction guarantees. Use `carina_aws_types::sdk::<service>` for SDK types,
operations, errors, and primitives. The facade never re-exports raw `Client`,
`Config`, or `config`; compile-fail doctests enforce that boundary. Its service
handles are constructed only with a permanent `ResendGuard` and the service's
idempotency lookup.
S3 Express session authentication is disabled. A rejecting Express credentials
provider also prevents an unguarded internal CreateSession client when an
operation overrides that flag.

Generated provider wrappers keep the closed operation API and stable token
handling. Add operation decisions to `carina-codegen-aws/src/resend_safety.rs`
and regenerate with `./scripts/generate-provider.sh`. KMS reference routing uses
the same facade factories. Provider-level AssumeRole uses
`carina_aws_types::GuardedAssumeRoleProvider`, whose STS requests are guarded as
non-idempotent and retain the base credentials and expiration-based refresh path.
Concurrent loads share one pending AssumeRole request, including after a caller
is cancelled; completed results are left to the consuming SDK identity cache.
Shared configuration loading uses `carina_aws_types::load_sdk_config`, supplied
with the provider session's `ProviderDiagnostics` (the guest runtime supplies
`ProviderDiagnostics::guest()` on WASM). Its signature is the same on every target:
`load_sdk_config(region, timeout, retry, diagnostics, AwsCredentialsSource)`.
The credentials source is required. `AwsCredentialsSource` accepts
`GuardedAssumeRoleProvider` or complete `Credentials` through `Into`.
`AwsCredentialsSource::new` accepts a refreshing async callback returning
`Result<Credentials, CredentialsError>`; it implements no SDK credentials trait.

Every target uses the private registering credentials provider. WASM also installs
the WASI HTTP transport through `carina_aws_types::wasi_http::AwsSdkParts`;
native tests retain their injected emulator transport. `AwsSdkConfig::for_test`
is the native-only injection point.
The loader returns `AwsSdkConfig`, which retains the session diagnostics and is
required by all guarded service factories. `AwsSdkConfig::with_source` replaces a
source without bypassing the target's credential policy; `in_region` and
`with_policy` preserve the source and diagnostics. No global diagnostic handle is
used. The crate never exposes aws-config's loaders or credential-provider builders. Use `aws-types` for `SdkConfig` and `Region`,
`aws-smithy-runtime-api` for `BehaviorVersion`, and `aws-smithy-runtime` for
`IdentityCache`.

Provider diagnostics and declared credentials require protocol 30 / WIT 0.5.0.
Emit warnings through `ProviderDiagnostics::emit` with typed errors or diagnostics. `ResendGuard::new`
requires the service's idempotency lookup and the session diagnostics handle;
retry summaries retain typed status, validated service code, connector kind and
attempt counters. Guest stdout/stderr are discarded by the host. Use
`panic_diagnostic` / `expect_diagnostic` for typed panic payloads.

Client safety comes from dependency visibility and permanent interceptors.
The hand-maintained `clippy.toml` governs read-state construction and is not a
codegen output.

## Code Generation

The `carina-codegen-aws` crate generates resource definitions from AWS Smithy JSON models:

```bash
cargo run -p carina-codegen-aws -- <smithy-model-path>
```

## Record measured AWS behaviour in the code, with date and region

Provider work regularly turns on how a specific AWS API actually behaves rather
than on what its documentation or Smithy model says: which fields a read returns,
whether an update accepts a change or silently ignores it, how a value is spelled
back, which changes force replacement. Verify these against real AWS
(`aws-vault exec <profile> -- ...`) before designing around them.

When an observation produces a code path — an override, a special-case branch, a
field that must be stripped or synthesised, a value spelling that has to be
translated — record the observation in a comment at that code path. Note what was
run, the **region**, the **date**, and which directions were checked.

```rust
// UpdateFunctionConfiguration accepts removing this block but the read-back is
// unchanged, so a presence toggle must force replacement rather than an
// in-place update. Measured us-east-1, 2026-08-12, both directions
// (add -> ValidationException; remove -> accepted but read-back unchanged).
```

The reason is re-measurement, not provenance. AWS behaviour changes, and a branch
whose justification lives only in a PR thread becomes an incantation nobody dares
touch. With a date and a region, a future reader can decide whether the
observation is still current and re-run it. Without them, the only safe move is
to leave the branch alone forever.

Applies equally to the codegen layer: a `resource_type_overrides()` entry or a
hand-written deviation from the Smithy model that exists because real AWS
disagrees with the model needs the same comment, since the generated output alone
cannot explain itself.

## Git Workflow

### Worktree-Based Development

```bash
git worktree add .worktrees/<branch-name> -b <branch-name> main   # Create worktree
git worktree list                                                  # List worktrees
git worktree remove .worktrees/<branch-name>                       # Delete worktree (from the main worktree)
```

## Code Style

- **Commit messages**: Write in English
- **Code comments**: Write in English
