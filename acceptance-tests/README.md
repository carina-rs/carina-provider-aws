# Acceptance Tests

## Authentication

Set `AWS_PROFILE` to select the account profile. For each carina invocation, the
harness expands its credentials with `aws configure export-credentials` and
passes the keys in the environment. Carina does not receive `AWS_PROFILE`.
AWS CLI calls in suites still use the selected profile. When the SSO session
has expired, run `aws sso login --profile <profile>` before retrying.
Each carina invocation uses the keys valid at its start without refreshing them,
so a session about to expire can fail a long apply; re-run `aws sso login` before
long runs.

## KMS decrypt

`kms_decrypt/run.sh` requires a pool account with the `alias/carina-test` KMS
key in `ap-northeast-1` (carina-test-000 has it). Select the account with
`AWS_PROFILE`. The suite generates a random plaintext and encrypts it at runtime;
no real ciphertext is stored in the fixtures. It proves decryption runs during
plan by rejecting valid base64 that is not a KMS ciphertext with a `kms.decrypt:`
error, then checks saved-plan apply, live apply, both real VPC tags, and plaintext
redaction in init, plan, apply, plan-verify, and destroy output, state, and the
saved plan. Failed runs print captured logs with the plaintext replaced.

## Remote provider initialization

`remote_init/run.sh [case-name-substring]` downloads the released
`carina-provider-aws` v0.15.0 from GitHub releases and the public `carina-rs/aws`
registry source. It checks lock contents, `--locked`, cache reuse, and checksum
and signature pins. It needs network access to `github.com`, `api.github.com`,
`objects.githubusercontent.com` and other release asset hosts, and
`registry.carina-rs.dev`. It uses no AWS profile, credentials, or AWS calls.
Carina runs with an empty environment (`env -i`), so `GITHUB_TOKEN` and proxy
variables are not passed; its few unauthenticated `api.github.com` calls can
fail under GitHub's unauthenticated rate limit or behind a required proxy.
Network-denied cache checks require macOS `sandbox-exec` and otherwise report
SKIP. The suite is picked up by the full acceptance run and is not part of CI's
offline shell-tests.

`L1g` and `L1r` run `carina validate` in the projects installed by `G1` (GitHub)
and `R1` (registry). Even with only `providers.crn` and zero resources, validation
loads the provider and reads its schema. These checks reuse lock-recorded consent
without `--accept-*` flags or consent environment variables; they use no token
and make no AWS calls. Filtering for either load check also runs its prerequisite
init case.

Validation exiting 0 passes. A non-zero exit also passes if the host reports that
the provider predates its minimum protocol, using either the incompatible WIT
package or minimum protocol version diagnostic with the instruction to rebuild
against the current carina protocol. This prints an expected-mismatch `NOTE`
under the PASS line, naming the pinned version and explaining that the pin needs
updating once a provider for the candidate protocol is released. Every other
load failure fails and prints the full output, including when the provider is
newer than the host supports.

Update `PIN_VERSION` in `remote_init/run.sh` if the release asset disappears,
carina refuses to install it, or an expected-mismatch note appears and a provider
for the candidate protocol has been released. The other acceptance suites also
cover loading with locally built providers.

## Previous-release mode

`CARINA_PREVIOUS_RELEASE=1` makes `in_place_update/run.sh` and
`create_before_destroy/run.sh` apply step 1 with the previous carina release and
previous aws provider, then continue with the candidate. When a fixture also uses
`provider awscc`, set `CARINA_PREVIOUS_AWSCC_WASM` to a previous awscc WASM that
the previous carina can load; it is used for the previous-carina steps and the
candidate awscc for the rest. It is never chosen automatically, and an awscc
fixture fails at init when it is not set.

## Persistent run registry and cleanup

Stateful acceptance tests register each fixture under
`${CARINA_ACCEPTANCE_HOME:-$HOME/.cache/carina-acceptance}/<repo>/runs/<run-id>/`.
`<repo>` is derived from the Git checkout's common directory unless
`CARINA_ACCEPTANCE_REPO` is explicitly exported to override it.
Each entry keeps its injected `main.crn`, local Carina state, and metadata for
the fixture, AWS account, and creating host. Each run also records its creating
host, PID, and process start time so PID reuse is not mistaken for a live run.
Temporary log directories may be removed, but a registry entry is removed only
after `carina state show --json` reports absent state or an empty resource list.

Use `./acceptance-tests/run-tests.sh cleanup` to destroy every registered
entry. `--accounts START-END` restricts cleanup to those accounts, and any
remaining arguments filter the stored fixture path by substring. For example:

```console
./acceptance-tests/run-tests.sh cleanup --accounts 3-3 ec2_vpc
```

Cleanup uses the account recorded in each entry. Unusable entries remain
registered and produce a non-zero exit: without fixture filters they are
validation failures (exit status 1), while unusable metadata that cannot be
matched against a fixture filter is skipped (exit status 3). Failed or
incomplete destroys also produce exit status 1 and remain registered, with
their paths printed for investigation. Runs whose creating process is still
alive on this host are reported as in progress and skipped. Runs created on
another host are also skipped and are never destroyed automatically. Destroy
or validation failures take precedence over skipped entries. If entries exist
but none match the requested accounts or fixture filters, cleanup reports `No
registry entries match`; an empty registry reports `No registered entries`.

Custom suites that are run directly also use this registry. Set `AWS_PROFILE`
to the account profile so the suite uses and records the same account for a
later cleanup.

## Known coverage gaps

The following resource types intentionally do not have runnable acceptance
fixtures:

- `aws.organizations.Organization`: skipped because the shared
  `carina-test-00X` pool accounts are already members of an AWS Organization,
  and `CreateOrganization` requires the caller account not to belong to one.
- `aws.organizations.Account`: skipped because account closure has AWS cooldowns
  and quotas, and closed accounts remain visible in the organization for 90 days,
  making repeated acceptance runs unsuitable for the shared pool.
- `aws.identitystore.User`: skipped because it requires an IAM Identity Center
  identity store, which exists in the organization management account rather
  than the pool accounts used by these tests.
