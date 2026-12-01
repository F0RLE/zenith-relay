---
name: relay-account-pool-lifecycle
description: Review or change Relay pool membership, renewal, quota, dispatch ownership, or account removal. Excludes API-source conversion, login-only work, and production Zenith pools.
---

# Relay account pool lifecycle

Integrate saved provider accounts with Relay's existing scheduler and credential
authority. The paths below cover Desktop and shared core. Hosted API-source
admission and purchase limits follow the
[Hosted server contract](../../../hosted/server/README.md#pool-members-and-activity),
not Desktop account quota policy.

Read the affected contracts in
[PLANNING.md](../../../docs/project/PLANNING.md#pool-and-execution).
For a new login/import method use the
[account connector skill](../relay-account-connectors/SKILL.md).
For additional implementations read the relevant
[refresh and ownership references](../relay-account-connectors/references/implementations.md#refresh-and-pool-ownership).

## Trace the account through its owners

- Admission: Desktop [pool membership](../../../desktop/src-tauri/src/local_pool/commands/pool/membership.rs)
  and [account route selection](../../../desktop/src-tauri/src/local_pool/commands/account_routes.rs)
  feed the shared [candidate builder](../../../crates/relay-core/src/runtime/build/accounts.rs).
- Renewal: shared [token authority](../../../crates/relay-core/src/accounts/token_authority/)
  and [connector refresh](../../../crates/relay-core/src/providers/chatgpt/connector/authority/)
  use Desktop [locks and diagnostics](../../../desktop/src-tauri/src/local_pool/accounts/authority/).
- Availability: [connector monitoring](../../../crates/relay-core/src/providers/chatgpt/connector/monitoring.rs)
  and Desktop [quota refresh](../../../desktop/src-tauri/src/local_pool/accounts/quota_refresh/)
  publish to the [scheduler](../../../crates/relay-core/src/scheduler/). Keep
  resource revisions and dispatch rechecks with their current owners.
- Removal/replacement: shared [removal policy](../../../crates/relay-core/src/accounts/removal.rs)
  and connector `import.rs`; follow the Desktop mutation/import adapters to
  durable commit and runtime retirement.

## Preserve the lifecycle distinctions

- Saved identity, pool membership, valid authorization, model access, quota,
  cooldown, and operator disable/draining are separate states. Pool membership
  requires explicit admission. Qualify auth, renewal, entitlement, quota, usage,
  recovery and live acceptance for each new connector.
- Derive eligibility from the issuing client's policy, not a displayed plan.
  A linked Desktop card has one selected route with separate grants and quota
  evidence. Route changes use the existing dispatch fences and retarget compatible
  automation selectors atomically; they never move continuation IDs.
- Do not infer access or quota from a sort rank. In automatic rotation, unreported
  SIWC plans have their own priority; linked quota is reference evidence, not a
  new grant or direct reading. See
  [plan priority tests](../../../crates/relay-core/src/scheduler/selection/tests/plan_priority.rs).
- Operator caps live in [quota limits](../../../crates/relay-core/src/quota/limits.rs)
  and the [Desktop mutation](../../../desktop/src-tauri/src/local_pool/accounts/mutations/quota_limits.rs).
  Use basis points for each confirmed 5-hour or weekly window; 100% removes
  the cap. For SIWC without own quota, use a fresh window from the displayed,
  explicitly linked native reader; save the cap on SIWC. A cap with stale or
  missing evidence blocks dispatch; do not clear it or change the continuation
  owner automatically.
- Coordinate renewal through the existing authority. Request preparation,
  monitoring, and any background renewal share that path. Bind refresh to the
  issuing client; reread credentials under the existing process/store locks
  and after a provider reply. A changed login, removed/re-added registration,
  or newer generation fences both success and failure from older work.
- Persist rotated credentials and generation before returning durable success.
  A persistence retry must not refresh the already rotated grant again.
  Transient or malformed replies preserve saved credentials; terminal grant
  errors require reauthentication only for the still-current login. Token-text
  equality alone is insufficient. Preserve operator disable, draining, and
  membership during recovery.
- Keep auth failures, throttling, unavailable models, monitoring failures,
  conversion errors, and unknown/completed execution distinct. Honor
  provider cooldown/reset evidence at its actual account/model scope. Do not
  infer a ban or response quality from a 429, transport error, or model name.
- Bind continuation and request results to the originating account, route,
  and relevant revision. Portable history does not prove replay is safe.
  Retry only under the existing execution-certainty contract; token recovery
  must not resend a possibly executed generation or adopt another account's
  opaque response state.
- Aggregate credits by provider ledger identity, not connection count or
  email. Keep recovery and runtime ownership explicit. Trash/delete, membership
  changes, and reauthentication fence pending refresh, quota, and dispatch
  work; late results must not recreate a registration or credential.

## Establish acceptance

Use [acceptance.md](references/acceptance.md) for the affected transitions.
Inspect existing coverage; run or extend checks only within task and harness
permissions. Use synthetic accounts and provider responses.

Use [relay-protocol-adapters](../relay-protocol-adapters/SKILL.md) only when the
account route changes a conversation conversion. Update existing contracts and
Help for implemented changes, and report reference revisions, deliberate
differences, performed checks, and any remaining live acceptance.
