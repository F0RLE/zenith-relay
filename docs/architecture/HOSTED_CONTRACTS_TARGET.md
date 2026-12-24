# Hosted target: implementation contracts

[Target service](HOSTED_TARGET.md#step-by-step-scenario-map) · [Current server](../../hosted/server/README.md) · [Hosted acceptance](../roadmaps/HOSTED.md)

For the implemented API use the [management](../../hosted/server/openapi.yaml) and [inference](../../hosted/server/inference.openapi.yaml) schemas. For proposed screens see the [web target](HOSTED_WEB_TARGET.md#screen-inventory).

[Implementation contract map](#implementation-contract-map) ·
[Target application and file ownership](#target-application-and-file-ownership) ·
[Naming, value types and schema boundaries](#naming-value-types-and-schema-boundaries) ·
[Persistent identity and access inventory](#persistent-identity-and-access-inventory) ·
[Persistent capacity and execution inventory](#persistent-capacity-and-execution-inventory) ·
[Persistent accounting and operations inventory](#persistent-accounting-and-operations-inventory) ·
[Transaction, external-effect and restart matrix](#transaction-external-effect-and-restart-matrix) ·
[Canonical execution and accounting states](#canonical-execution-and-accounting-states) ·
[Hosted API and browser contract inventory](#hosted-api-and-browser-contract-inventory) ·
[Configuration and local data placement](#configuration-and-local-data-placement) ·
[Design decisions that must not be guessed](#design-decisions-that-must-not-be-guessed)

## Implementation contract map

The names below describe the **target**, not a file inventory. For example,
the current server handles management through [HTTP](../../hosted/server/src/http.rs)
and stores text reservations in [inference/store.rs](../../hosted/server/src/inference/store.rs)
and [PostgreSQL](../../hosted/server/migrations). Start at the
[code map](README.md#find-the-owning-code) or [server modules](../../hosted/server/src/lib.rs)
before adding a file. This map fixes vocabulary and ownership; the detailed work packages
expand each affected object into its full field/API/test specification before code.
Do not create empty files or tables just to match the map. The inventory is not
executable DDL or a claim that all field-level decisions are already resolved.

| Contract ID | Canonical subject | Implementing packages |
| --- | --- | --- |
| HC-01 | Application/file ownership and shared-code reuse | H01, H02, H13, H15 |
| HC-02 | Names, types, tenant references and migrations | H02 and every persistence package |
| HC-03 | Identity, sessions, owner access and key authority | H05, H06, H09 |
| HC-04 | Inventory, grants, catalog and commercial eligibility | H01, H07, H15 |
| HC-05 | Tariffs, journal, holds, payments and corrections | H04, H08, H10 |
| HC-06 | Execution, attempts, idempotency and recovery | H01, H09, H10, H11 |
| HC-07 | Customer API, errors, notices and compatibility | H02, H06, H09, H12, H13, H14 |
| HC-08 | Reporting, diagnostics, privacy, retention and deletion | H12, H14, H15, H16 |
| HC-09 | Vault consistency, jobs, fencing and external effects | H03, H07, H08, H10, H11, H16 |
| HC-10 | Web/operator state and distribution | H13, H14, H15 |
| HC-11 | Configuration, release, recovery and operations | H02, H16, H17 |
| HC-12 | Commercial decisions and end-to-end acceptance | H00, H17 |

### Target application and file ownership

[`zenith-relay-hosted`](../../hosted/server/Cargo.toml) is a separate Rust crate.
Hosted calls `relay-core` for provider execution. It does not import Desktop's
SQLite or authentication state. Keep one modular backend, not a service per module.

Start from the existing code on the left. The right column describes the
target responsibility, not a claim that every feature has shipped. Use the
[code and test map](README.md#find-the-owning-code) for callers and regressions
and the [Hosted roadmap](../roadmaps/HOSTED.md#engineering-priorities) for open work.

| Existing entry points | Target responsibility |
| --- | --- |
| [CLI](../../hosted/server/src/main.rs), [configuration](../../hosted/server/src/config.rs), [HTTP](../../hosted/server/src/http.rs) | Compose listeners and shared state, validate configuration and coordinate shutdown. |
| [Database](../../hosted/server/src/db.rs), [migrations](../../hosted/server/migrations) | Own SQLx pools, transaction boundaries and append-only schema changes. |
| [Identity](../../hosted/server/src/identity.rs), [owner authentication](../../hosted/server/src/auth.rs), [customer keys](../../hosted/server/src/access.rs) | Keep workspaces, linking, recovery, sessions, fresh verification, pairing and inference grants distinct. A verified key is not admission. |
| [Connections](../../hosted/server/src/auth/connections.rs), [pool and catalog](../../hosted/server/src/auth/catalog.rs), [transfers](../../hosted/server/src/transfers.rs) | Authorize revisioned changes, provide safe projections and retain audit evidence. |
| [Service mode](../../hosted/server/src/auth/service.rs), [readiness](../../hosted/server/src/auth/service/readiness.rs) | Fence staged changes and closure using setup evidence, without a second admission or health authority. |
| [Public models](../../hosted/server/src/http/public_models.rs), [inference](../../hosted/server/src/inference.rs) | Project qualified offers for each audience. Keep admission, reservations, physical attempts and cancellation on the execution path. |
| [Accounting](../../hosted/server/src/accounting.rs), [payments](../../hosted/server/src/payments.rs) | Separate tariffs, holds, journal and settlement from merchant intents, events, refunds and reconciliation. |
| [Private account link](../../hosted/server/src/account_link.rs), [inventory](../../hosted/server/src/auth/local_accounts.rs), [dispatch](../../hosted/server/src/inference/account_dispatch.rs) | Separate [account execution](HOSTED_DEPLOYMENT_TARGET.md#independent-account-execution) from control without a second selector or wallet. |
| [Request store](../../hosted/server/src/inference/store.rs), [WebSocket](../../hosted/server/src/inference/websocket.rs) | Scope checkpoints to authorized continuations. Qualify durable turns and any encrypted payload retention [per profile](../roadmaps/HOSTED.md#h11--continuations-and-durable-completed-turns). |
| [Customer reports](../../hosted/server/src/history/reports.rs), [owner reads](../../hosted/server/src/auth/usage.rs), [updates](../../hosted/server/src/http/usage_updates.rs), [exports](../../hosted/server/src/http/usage_export.rs) | Scope aggregates, filters, receipts, change signals and bounded downloads to the reader. |
| [Request diagnostics](../../hosted/server/src/inference/diagnostics.rs), [owner capture](../../hosted/server/src/auth/diagnostic_capture.rs) | Project existing evidence; temporary capture cannot authorize execution or settlement. |
| [Notices](../../hosted/server/src/auth/notices.rs), [customer notifications](../../hosted/server/src/notifications.rs) | Reuse durable jobs for outbox delivery and preferences. Notifications never own money or identity verification. |
| [Vault](../../hosted/server/src/vault.rs), [operations](../../hosted/server/src/operations.rs), [recovery](../../hosted/server/src/inference/recovery.rs) | Keep versioned secret references and bound background work with fencing and recovery. |
| [Auxiliary worker](../../hosted/worker/src) | Share the link protocol; the primary retains admission and settlement. |
| [Server fixtures](../../hosted/server/tests), [operator guides](../../hosted/server/README.md#operator-shortcuts), [deployment](../../hosted/deploy) | Cover integration and crash cases with PostgreSQL and synthetic data. Ship installation, proxy, monitoring and backup procedures alongside the build. |
| [Web app](../../hosted/web/README.md#structure) | Keep an independent build, typed client, role-specific UI, translations and tests. No database or vault access. |

The customer cabinet and `/admin` may share a static artifact, never a session realm
or authorization check. Rendering a hidden admin page is not access control.

Existing reuse anchors: `crates/relay-core/src/gateway.rs`, `runtime.rs`, `protocol/`,
`scheduler/`, `accounts/`, `sources/`, `pricing/`, `usage/`; Desktop reference flows:
`desktop/src-tauri/src/local_pool/{state.rs,store/vault.rs,accounts/authority.rs,usage_writer.rs}`.
H01 identifies actual exported integration points and necessary narrow shared changes.
These paths do not authorize copying local SQLite/auth assumptions into Hosted.
Reuse/extract the vault primitive only after format/crash guarantees are checked;
no new cipher and no whole Desktop dependency for one helper.
Shared changes retain Desktop regression coverage.

### Naming, value types and schema boundaries

Use a dedicated PostgreSQL database with application objects in `relay_hosted`.
Tables, columns and JSON fields use `snake_case`; Rust types are singular, tables
plural. New Hosted entity IDs are UUIDs. Existing core/provider/model identifiers
retain their validated types and meanings. IDs never prove access. Tenant-owned
references include `workspace_id` and a composite foreign key to the same workspace;
installation-owned data is explicitly classified, not assigned a magic customer ID.

| Value | Storage and wire rule |
| --- | --- |
| ID | PostgreSQL `uuid`; opaque JSON string; server-generated ownership references |
| Time | `timestamptz`; RFC 3339 UTC wire value; persisted deadlines never reset on retry |
| Money | Signed `bigint` microUSD; checked arithmetic; JSON decimal integer string, `currency: "USD"`, `precision: 6` |
| Token count | Nullable nonnegative `bigint`; decimal integer string or null; separate completeness |
| Purchase or selling rate | Exact `numeric(30,12)` USD per million tokens; canonical decimal string, explicit component/band/tier |
| Revision | Nonnegative `bigint`; decimal string on wire; owner transaction increments, mutations compare expected revision |
| Status/code | Finite validated set; compatibility/migration review before introducing a value |
| Digest/verifier | Versioned binary digest and algorithm/key version; no plaintext token or unkeyed low-entropy request hash |
| Metadata | Typed columns first; JSONB only for a versioned allowlisted bounded schema, not arbitrary headers/provider payloads |

Rate precision is not an actual tariff. Reject out-of-range precision rather than
silently round it. Checked exact wider intermediates and the existing single final
rounding rule own money. Browser `Number` may produce bounded chart coordinates,
never authoritative wallet/settlement arithmetic.

Do not cast a retail-rate string to integer microUSD per million. The
[Hosted calculator](../../hosted/server/src/accounting.rs) and the catalog/editor
share [exact rate vectors](../../hosted/server/tests/fixtures/retail-rates.json).
For example, `0.000000400000` USD per million × 3,000,000 ordinary
input tokens = 1.2 microUSD, rounded **once** to a 2 microUSD debit when it is
the only component. The editor must round-trip that rate exactly; customer
display must not turn it into a free offer. Journal integers and tariff decimals
have different units and wire parsers.

Each record has a required server-generated `id` and `created_at`, unless its
explicit composite key replaces `id`. Mutable records add `updated_at` and
`revision`; append-only records have no generic update path. `?` in the inventories
means nullable with explicit absent/not-observed meaning; other listed fields are
required. Required business values have no invented default. Do not make a field
optional to avoid finishing its specification.

Before DDL, specify every column's type/range/length/default, unique/check
constraint, tenant foreign key/delete action, writer, reader, sensitivity and
retention. Name every query and its matching index, including descending stable
pagination and pending-work scans. Default to `RESTRICT` for referenced financial
or security evidence; explicit jobs own tombstone/anonymization. A user deletion
must not cascade into journal/settlement deletion.

Use ordered SQL files under `hosted/server/migrations/`, starting from the
[first-release baseline](../../hosted/server/README.md#database-baseline).
Applied migrations are immutable. One controlled
runner holds database-level migration exclusion. Separate runtime, migrator and
backup roles; the runtime cannot alter schema or rewrite protected journal rows.
Authorization remains mandatory even if RLS is enabled; transaction-local scope
must be cleared before pooled connections are reused.

### Persistent identity and access inventory

| Table | Domain fields beyond common fields | Constraint and meaning |
| --- | --- | --- |
| `installations` | `owner_user_id?`, `setup_state`, `authorization_epoch` | Singleton; owner set only by verified local provisioning |
| `users` | `status`, `display_name?`, `authorization_epoch`, `deleted_at?` | Internal person, not email identity; suspension spans all login channels |
| `workspaces` | `owner_user_id`, `kind`, `status`, `authorization_epoch` | One personal workspace per user; no implicit team access |
| `identity_providers` | `realm`, `kind`, `issuer`, `client_id`, `secret_ref?`, `enabled`, `configuration_version` | Separate owner/customer registrations; secret rotation is not issuer replacement |
| `external_identities` | `provider_id`, `subject`, `user_id`, `linked_at`, `revoked_at?` | Customer realm, unique `(provider_id, subject)`; no email-based merge |
| `auth_attempts` | `realm`, `purpose`, `provider_id?`, `user_id?`, `challenge_digest`, `secret_ref?`, `expires_at`, `consumed_at?` | One-use setup/login/link or second-factor state with protected exchange secrets and no API access |
| `admin_credentials` | `user_id`, `credential_id`, `public_key`, `user_handle`, `authenticator_metadata`, `revoked_at?` | Unique credential ID; library-required counter/backup state, no private key |
| `admin_identity_links` | `user_id`, `provider_id`, `subject`, `revoked_at?` | Unique `(provider_id, subject)` for owner-approved links to owner registrations; linking grants no role |
| `owner_totp_factors` | `owner_id`, `id`, `sealed_seed`, `last_step`, `window_started_at`, `window_attempts` | One active factor per owner; protected seed, durable check budget and atomic replay fence |
| `owner_totp_changes` | `owner_id`, `confirmed_by`, `action`, `at` | Append-only enrollment, replacement and removal audit, without setup material |
| `admin_assignments` | `user_id`, `role`, `granted_by?`, `revoked_at?`, `login_revision` | Installation owner only initially; revision fences pending sign-ins after factor changes |
| `sessions` | `realm`, `user_id`, `token_verifier`, `authorization_epoch`, `last_seen_at`, `expires_at`, `fresh_verified_at?`, `revoked_at?` | Customer/admin realms distinct; server revocation and idle/absolute expiry |
| `management_devices` | `owner_user_id`, `device_label`, `credential_verifier`, `scope`, `expires_at`, `revoked_at?` | Explicit owner-approved pairing within the limited Desktop scope; no full owner grant or permanent master-token login |
| `inference_keys` | `workspace_id`, `issue_operation_id`, `assigned_user_id?`, `public_prefix`, `secret_verifier`, `verifier_version`, `status`, `expires_at?`, `last_used_at?`, `authorization_epoch` | Unique workspace issuance operation; recover only the masked result. Secret shown once; does not authenticate customer/admin APIs |
| `key_policies` | `workspace_id`, `key_id`, `policy_version`, `allowed_operations`, `model_scope`, `limit_policy` | Typed narrowing of workspace grants; H09 specifies each policy field |
| `revocation_events` | `target_kind`, `target_id`, `workspace_id?`, `authorization_epoch`, `reason_code`, `effective_at` | Durable restore fence; no resurrection of revoked access |

Changing a provider issuer creates a new authority registration, not a silent
reinterpretation of old subjects. Verification happens outside the DB transaction;
registration then atomically creates/claims identity, user, personal workspace,
empty wallet and ledger-account bindings. Conflicting callbacks resolve the same
identity. Display metadata is bounded optional presentation, never a matching key;
do not store raw external profile payloads.

### Persistent capacity and execution inventory

| Table | Domain fields beyond common fields | Constraint and meaning |
| --- | --- | --- |
| `connections` | `owner_scope`, `workspace_id?`, `source_kind`, `connector_id`, `core_connection_id`, `secret_ref`, `status`, `authorization_epoch` | Inventory independent of pool membership; connector identity preserves provider family and credential semantics, not a default ChatGPT client |
| `connection_auth_attempts` | `owner_scope`, `workspace_id?`, `actor_id`, `connector_id`, `target_connection_id?`, `expected_authorization_epoch?`, `connector_configuration_version`, `state`, `state_version`, `secret_ref?`, `expires_at`, `consumed_at?` | One-use provider connection onboarding/reauthentication, separate from customer/admin `auth_attempts`; protected exchange state, actor/target binding and cancellation/replacement fences |
| `connection_imports`, `connection_import_items` | Operation: installation/actor and optional paired device, operation ID, selection digest, expected revision, state and expiry. Item: operation/item ID, source kind, safe identity/proxy refs, stage/fence, result and destination ref | H07/H15: one result per approved item; commit its result with the inventory change. Keep ownership/recovery evidence until resolved. File contents, proxy passwords and tokens never enter the manifest or receipt. |
| `pools` | `owner_scope`, `workspace_id?`, `core_pool_id`, `status`, `policy_version`, `core_policy` | Reuse core validated pool policy; no new parallel scheduling semantics |
| `pool_members` | `pool_id`, `connection_id`, `enabled`, `drain_state`, `core_policy_version`, `core_policy` | Physical identity shared across aliases/protocols, not multiplied capacity |
| `route_qualifications` | `connection_id`, `public_model_id`, `upstream_model_id`, `operation`, `protocol`, `credential_class`, `evidence_version`, `status`, `expires_at?` | Exact-route permission/usage/bounds evidence, not trust in model names |
| `model_grants` | `workspace_id`, `public_model_id`, `route_scope`, `allowed_operations`, `status`, `authorization_epoch` | Can only narrow eligible capacity; no client-selected foreign source |
| `configuration_revisions` | `scope`, `subject_id`, `previous_revision?`, `schema_version`, `safe_configuration`, `actor_id` | Validated, monotonic and secret-free. Catalog `modelDisplayOrder`, per-API markup/purchase limits, selling rules and pool/offer supply policy have distinct scopes; a rotation edit cannot grant paid fallback |
| `requests` | `workspace_id`, `key_id`, `assigned_user_id?`, `endpoint`, `public_model_id`, `supply_policy_revision`, `execution_state`, `state_version`, `terminal_reason?`, `admitted_at?`, `dispatched_at?`, `terminal_at?`, `reconciliation_deadline?` | Logical execution/minimal financial anchor; retain the admitted supply scope, not prompts or answers |
| `request_details` | `workspace_id`, `request_id`, `safe_labels`, `user_agent_label?`, `timings`, `safe_error?`, `expires_at` | Short-lived detail separate from retained settlement evidence |
| `request_attempts` | `workspace_id`, `request_id`, `attempt_number`, `connection_id`, `route_revision`, `fallback_consent_revision?`, `quota_evidence_ref?`, `source_rate_revision?`, `purchase_month_utc?`, `purchase_bound_micro_usd?`, `accounted_purchase_micro_usd?`, `execution_certainty`, `state`, `observed_usage`, `usage_completeness`, `expense_evidence`, `started_at`, `ended_at?` | Unique request/attempt number; paid fallback evidence and physical expense stay separate from the logical charge |
| `idempotency_claims` | `workspace_id`, `key_id`, `endpoint`, `key_digest`, `request_digest`, `digest_version`, `request_id`, `defaults_snapshot`, `expires_at` | Unique scoped key digest; claim/request/reservation commit together |
| `continuation_sessions` | `workspace_id`, `key_id`, `origin_request_id`, `origin_attempt_id`, `provider_scope`, `model_id`, `endpoint`, `adapter_version`, `authorization_epoch`, `turn_version`, `state`, `expires_at` | Tenant/key/provider ownership; metadata alone is not replay material |
| `continuation_checkpoints` | `workspace_id`, `session_id`, `turn_version`, `request_id`, `call_correlations`, `payload_ref?`, `payload_schema_version?`, `committed_at`, `expires_at` | Unique session/turn; committed compatible state only |
| `execution_leases` | `subject_kind`, `subject_id`, `owner_instance_id`, `fencing_token`, `expires_at`, `last_heartbeat_at` | Stale owner cannot dispatch or overwrite newer state |

H07 finishes the pool/grant dictionaries against actual shared types before DDL;
the map does not authorize serializing a whole runtime object graph. Retain safe
historical source references after deletion. Secret removal and late refresh cannot
resurrect a connection. Hosted admission and the core scheduler have one documented
ownership handoff, not two independent counters claiming the same physical slot.

### Persistent accounting and operations inventory

| Table | Domain fields beyond common fields | Constraint and meaning |
| --- | --- | --- |
| `api_source_rate_revisions` | `connection_id`, `upstream_model_id`, `operation`, `service_tier`, `context_band`, `currency`, `component_rates`, `revision`, `effective_at` | Private purchase rates for one source variant; retain the revisions used by attempts and markup reviews |
| `api_purchase_periods` | `connection_id`, `month_start_utc`, `accounted_micro_usd`, `outstanding_bound_micro_usd` | One row per connection/month, rebuilt from attempts. Updated with the dispatch permit or expense reconciliation; not a wallet |
| `tariff_versions` | `public_model_id`, `currency`, `version`, `effective_at`, `status`, `rounding_version`, `pricing_review_refs` | Immutable published selling rates. Owner-only references identify the reviewed rule and just the purchase/default revisions it used. Holds use the saved tariff, not those inputs |
| `tariff_components` | `tariff_version_id`, `operation`, `component`, `context_band`, `service_tier`, `usd_per_million` | Exact selling rates for non-overlapping components of the offer; missing is not zero |
| `wallets` | `workspace_id`, `currency`, `available_micro_usd`, `reserved_micro_usd`, `version`, `spending_state` | Unique workspace/currency; nonnegative journal-rebuildable projections; reserved total includes separately disclosed inference/refund holds |
| `ledger_accounts` | `workspace_id?`, `account_kind`, `currency` | Explicit customer available/reserved and installation clearing/revenue/adjustment accounts |
| `journal_transactions` | `operation_kind`, `operation_id`, `workspace_id?`, `currency`, `reason_code`, `actor_id?`, `request_id?`, `payment_id?`, `reverses_transaction_id?` | Unique operation; append-only balanced group; original corrections remain visible |
| `journal_postings` | `transaction_id`, `account_id`, `amount_micro_usd`, `sequence` | Signed exact amounts sum to zero per transaction/currency; no isolated posting commit |
| `reservations` | `workspace_id`, `wallet_id`, `request_id`, `hold_micro_usd`, `state`, `tariff_version_id`, `sizing_snapshot`, `policy_version`, `closed_at?` | One per logical request; bounded hold and atomic once-only closure |
| `settlements` | `workspace_id`, `request_id`, `reservation_id`, `charge_micro_usd`, `basis`, `usage_snapshot`, `journal_transaction_id?`, `settled_at` | Unique reservation closure; explicit zero/waiver without fictitious money postings |
| `merchant_bindings` | `id`, `provider_id`, `environment`, `merchant_identity`, `secret_ref`, `revision` | Installation-owned connection. Changing merchant identity or environment creates a distinct binding; rotating credentials does not reassign existing payments. |
| `payment_method_revisions` | `method_id`, `revision`, `merchant_binding_id`, `adapter_method`, `channel`, `fee_bearer`, `display_order`, `state`, `check_ref?` | Only the qualified, published revision is selectable for a new quote. Changing who pays the fee never reprices an accepted quote. Disabling a method preserves its history and settlement references. |
| `payment_intents` | `workspace_id`, `wallet_id`, `operation_id`, `quote_ref`, `method_id`, `method_revision`, `provider_id`, `merchant_binding_id`, `merchant_reference?`, `quoted_currency`, `quoted_amount`, `credit_micro_usd`, `state`, `expires_at` | Claim operation and accepted quote once for this wallet before contacting the merchant; provider reference may not exist yet. Redirect alone cannot credit funds |
| `payment_events` | `provider_id`, `merchant_binding_id`, `provider_event_id`, `merchant_reference`, `event_kind`, `verified_at`, `processing_state`, `safe_evidence`, `processed_at?` | Unique provider/binding/event; binding identifies the merchant account and environment, not the current signing-secret version. Resolve the same intent/economic effect across credential rotation. No raw webhook archive. |
| `payment_refunds` | `workspace_id`, `wallet_id`, `payment_intent_id`, `operation_id`, `amount_micro_usd`, `provider_reference?`, `state`, `reservation_state`, `hold_micro_usd?`, `reserve_transaction_id?`, `close_transaction_id?`, `reason_code` | Unique operation; refund reservation is `none`, `held`, `consumed` or `released`, independent of inference; unknown provider effect cannot release spendable funds |
| `durable_jobs` | `kind`, `dedupe_key`, `safe_payload`, `state`, `not_before`, `attempt_count`, `max_attempts`, `lease_owner?`, `fencing_token`, `lease_until?`, `last_error_code?` | Bounded at-least-once work with idempotent effects, never a generic inference retry job |
| `usage_daily` | `workspace_id`, `day_utc`, `model_id`, `key_id`, `metric_version`, `coverage`, `counts`, `tokens`, `net_charge_micro_usd`, `latency_summary` | Rebuildable adjustment-aware projection; no body/User-Agent dimensions |
| `notification_outbox` | `event_key`, `event_kind`, `workspace_id?`, `subject_kind`, `subject_id`, `subject_revision`, `audience`, `template_key`, `safe_parameters`, `state`, `not_before`, `expires_at` | Unique domain effect/revision; commit with the source transition; bounded fanout, no raw message or copied financial authority |
| `notifications` | `workspace_id`, `user_id`, `event_key`, `template_key`, `safe_parameters`, `read_at?`, `superseded_at?`, `expires_at` | Unique recipient/event; current authorization rechecked on read/action; opaque event key survives outbox cleanup |
| `notification_preferences` | `workspace_id`, `user_id`, `event_preferences`, `low_balance_micro_usd?`, `balance_episode_id?`, `balance_below_threshold?`, `observed_wallet_revision?`, `external_channel_id?`, `protected_recipient_ref?`, `recipient_revision`, `recipient_verified_at?`, `consent_at?` | Unique workspace/user; durable threshold episode/rearm state; external delivery requires explicit consent and verified channel-specific binding, never just a login claim |
| `notification_deliveries` | `workspace_id`, `user_id`, `event_key`, `channel_id`, `recipient_revision`, `operation_id`, `state`, `attempt_count`, `provider_reference?`, `next_attempt_at?`, `expires_at`, `last_error_code?` | Unique recipient/event/channel; bounded queued/sent/failed/unknown/suppressed delivery, no exactly-once claim where provider cannot deduplicate |
| `service_control` | `installation_id`, `mode`, `admission_epoch`, `qualification_scope_ref?`, `operation_id`, `reason_code`, `changed_by`, `changed_at` | One row per installation; revision-CAS mode + admission fence; qualification scope is protected verified-subject/workspace policy, never a public bypass flag |
| `readiness_results` | `check_id`, `scope`, `status`, `required`, `config_revision`, `artifact_revision`, `checked_at?`, `valid_until?`, `evidence_ref?`, `reason_code?` | Safe check history; only current applicable evidence can authorize activation; invalidated/expired evidence is not green |
| `service_announcements` | `kind`, `state`, `target_kind`, `target_id?`, `target_revision?`, `affected_public_models`, `effective_at`, `ends_at?`, `template_key`, `safe_parameters`, `published_at?`, `operation_id`, `actor_id` | A scheduled change references a domain revision. Informational `service_notice` uses a fixed template with bounded plain-text title/body; `published_at` fixes its audience cutoff and immediate effective time. |
| `model_health_observations` | `public_model_id`, `qualification_scope`, `observed_at`, `valid_until`, `condition`, `evidence_revision` | Bounded service-health evidence for the 7-day status window; query only applicable routes, never expose source IDs. Customer traffic metrics use scoped usage records, not these observations. |
| `audit_events` | `actor_kind`, `actor_id?`, `workspace_id?`, `action`, `target_kind`, `target_id`, `outcome`, `reason_code`, `safe_changes`, `correlation_id` | Append-only privileged/security evidence; no plaintext secrets/assertions |
| `diagnostic_events` | `diagnostic_version`, `scope_kind`, `workspace_id?`, `request_id?`, `attempt_id?`, `job_id?`, `connection_id?`, `capture_session_id?`, `component`, `stage`, `origin?`, `code`, `category`, `severity`, `summary_key`, `safe_parameters`, `cause_status`, `safe_evidence`, `correlation_id`, `occurred_at`, `observed_at`, `sequence`, `expires_at` | Bounded non-authoritative observations; common `id` is DTO `event_id`; retries preserve event identity, no raw payload or copied current wallet/execution state |
| `diagnostic_sessions` | `owner_id`, `authorization_epoch`, `operation_id`, `scope_kind`, `scope_refs`, `reason_code`, `state`, `started_at`, `expires_at`, `ended_at?`, `limits`, `consumed_events`, `consumed_bytes`, `fencing_token`, `stop_reason?` | Owner-only scoped temporary capture; unique start operation and serialized installation-wide active limit; original expiry never extended |
| `deletion_tombstones` | `subject_kind`, `subject_id`, `workspace_id?`, `effective_at`, `retention_policy_version` | Restore reapplies removal/expiry without erasing required financial evidence |
| `vault_bindings`, `connection_secret_slots`, `vault_recovery_frames` | Installation binding, slot generation/revision, digest of authenticated ciphertext | Frame commits with its reference; the key stays outside PostgreSQL. Shared proxy references keep one frame until the last reference is removed. |

Refund reservations use a distinct customer refund-reserved ledger account, not an
inference request row. The public wallet projection returns total reserved plus
`inference_reserved_micro_usd` and `refund_reserved_micro_usd` whose sum must match.
Financial closure cannot depend on notice retention or delivery state. H04 completes
the balanced posting chart and concurrent refund/spend guards under HD-04.

Notification preference state is current policy; outbox/notice/delivery records are
not identity or authorization evidence. A low-balance episode has a stable key and
durable rearm state scoped to the preference revision; H12 specifies its transaction
and index so worker replay cannot notify repeatedly. Expired notices/outbox payloads
cannot cascade into journals, audit or an active delivery. Cleanup removes eligible
children first or retains only an opaque event reference; no copied payload outlives
its allowed expiry. Pending work has a finite deadline and terminal reason.

H02/H12/H16 freeze indexes for pending outbox/jobs, own-user `(created_at, id)`
notice pagination, unique recipient/event delivery, due change activation and
current readiness scope/revision. Enforce server-owned audience/scope and protected
recipient references; neither null workspace nor a supplied user ID creates access.
Do not serialize free-form message templates, credentials or arbitrary URLs into
these JSON fields. Lifecycle/qualification policy mutations remain separately audited.

`qualification_scope_ref` references a protected `configuration_revisions` row, not
a file/URL or client-selected JSON. Its versioned allowlist binds registered provider
IDs to digests of verified subject identities, digest version, optional resolved
workspace IDs and grant expiry. H06 obtains an unregistered test identity through
normal verified login-attempt evidence before owner approval; approval does not
itself create a wallet or admin role. New qualification and pause receipts record
`confirmed_by_passkey_id`; older receipts leave it null. Registration/dispatch
recheck the current scope revision and expiry. H05/06 specify allowed fields,
bounds and digest rotation; raw assertions, tokens and email-based identity
shortcuts are forbidden.

Diagnostic reads compose current execution/accounting state from its domain owner
with optional chronological observations; `diagnostic_events` is not another ledger,
attempt scheduler or source of terminal truth. Do not copy every runtime log into
PostgreSQL. Retain allowlisted transitions/errors and explicitly scoped capture
detail with bounded ingest, queue, event-size and storage budgets. When a budget or
sink fails, report partial/unavailable coverage rather than a complete empty result.
H12 fixes how coverage/watermarks are recorded and conservatively recovered after
restart; the domain's required evidence is not optional telemetry.

Event `scope_kind` is `request`, `job` or `component`, derived server-side. Request
events require matching workspace/request/attempt references; job/component events
are owner-only. Optional connection references are validated against the resolved
scope, not accepted from a caller. A null workspace or client-supplied correlation
ID never grants access. H12 defines composite reference checks and stable indexes
for `(workspace_id, request_id, created_at, id)`, owner operations by time/component,
and expiry cleanup before DDL. Scope-bound cursors use server insertion order;
`occurred_at`/source sequence describe the observed timeline, not a total cross-
component ordering. Late arrivals and missing stages remain explicit.

Deleting closed capture-session metadata clears only optional `capture_session_id`
backreferences (`SET NULL`), never still-eligible request events. Privileged audit
keeps its opaque target ID independently; it cannot cascade with session cleanup.

Capture states are `active` -> `stopped`, `expired`, `exhausted` or `revoked`;
terminal sessions cannot reopen. Start commits the authorized scope, fixed deadline,
limits and audit atomically before collection. Stop and terminal reason use the
existing fenced/idempotent job primitives. Budget reservation happens before append;
concurrent collectors cannot each consume the full installation allowance. Restart
never resets counters/deadlines; unsafe recovery closes capture with a recorded
reason. H16 qualifies byte/event/rate limits, durable accounting of capture budgets,
expiry enforcement and restart behavior without introducing a second job system.
If expiry, authority or remaining budget cannot be established, collection stops
immediately. Audit-storage failure cannot delay stopping or authorize more capture;
record closure on recovery and disclose any missing audit evidence, never invent it.

H04 expands ledger accounts into a precise chart and posting matrix for top-up,
hold, settle, release, refund, chargeback and adjustment before money code. Positive
customer available/reserved postings increase those projections; counter-postings
balance them. Name each operation's preconditions, zero-case behavior and postings;
account names alone are not an accounting algorithm. No customer ledger-edit API.

A posting may reference its transaction's customer accounts or explicitly allowed
installation clearing/revenue accounts, never another customer's accounts. Null
workspace scope is restricted to named installation account kinds, not an
authorization bypass. Enforce those references in schema and accounting writers.
Report corrections apply to request-linked postings only; a top-up refund is wallet
activity, not negative model usage.

The base hold/closure invariants use `H` for reserved amount and `C` for charge:

| Operation | Customer available delta | Reserved delta | Condition |
| --- | --- | --- | --- |
| Verified top-up `T` | `+T` | `0` | Unique verified payment; currency/quoted credit match |
| Reserve `H` | `-H` | `+H` | Available at least `H`; exact request/key/grant/price snapshot valid |
| Settle `C` | `+(H-C)` | `-H` | Exact held reservation; `0 <= C <= H`; revenue/clearing counter-postings |
| Release | `+H` | `-H` | Same closure guard; explicit waiver/non-dispatch reason |
| Late lower charge correction `D` | `+D` | `0` | Unique compensating operation referencing original charge; no hold reopening |

For the first funding slice, the trusted input is an **already accepted invoice**.
Checkout owns the workspace, quote, merchant binding, payable currency and integer
minor-unit total, and the separate USD wallet credit. The adapter verifies the
delivery before opening a database transaction. Its configured binding identifies
one provider, merchant and environment; the delivery supplies only event and invoice
references (1–128 printable non-space ASCII bytes), paid currency and positive
minor-unit amount. No browser, redirect or event supplies the wallet or its credit.

Claim `(binding, event)` against the matching invoice, then lock its wallet.
One receipt per invoice posts `+credit` to that workspace's USD available account
and `-credit` to installation payment clearing, in the same commit as the wallet
update. A second event for that invoice returns the original receipt; reusing an
event for another invoice is a conflict. A missing reference or mismatched amount
is not consumed. Reconcile lost acknowledgements by redelivering the same verified
facts. These are existing obligations even when admission is closed. Wallets and
account bindings start empty in the personal workspace creation transaction.
Only the private settlement role may execute the posting function; it has no
direct table writes. Keep intent, matched event, receipt and postings together as
financial evidence, with no cascading deletion.

Refund/chargeback after funds are spent needs an explicit H04/H08 policy: record
the externally imposed obligation separately, restrict new spending and reconcile;
never delete historical spend, make reserved funds silently negative or ignore the
external reversal. The receivable/posting representation and customer disclosure
are blocking finance decisions, not assumed implementation details.

### Transaction, external-effect and restart matrix

| Operation | Atomic durable boundary | Failure/duplicate rule |
| --- | --- | --- |
| Registration | Identity claim + user + workspace + empty wallet/account bindings | Duplicate callbacks resolve one identity; no transaction during external verification |
| Key issuance | Unique scoped issue-operation claim + verifier/scope + audit | Lost response looks up the masked record; revoke/reissue explicitly, never recover plaintext |
| Request reserve | Idempotency claim + guarded wallet update + postings + request/hold/price snapshot | Commit-ack loss triggers same-operation lookup, not new generation |
| Dispatch | Fenced intent/attempt and, for paid API supply, a revision-checked purchase allowance and period update in the same commit before send | Lost acknowledgement recovers the existing attempt and bound; uncertain send or expired lease cannot authorize resend |
| Terminal observation | Versioned execution/usage evidence + required continuation checkpoint | Already streamed output cannot be recalled; failed commit cannot advertise resumable success |
| Settle/release | Conditional held-state closure + settlement + balanced postings + wallet projection | Duplicate closer reads original outcome, never a second debit |
| Payment credit | Verified event claim + intent transition + journal credit + receipt reference | Duplicate/out-of-order events cannot credit twice; external reconciliation outside locks |
| Refund | Durable operation claim, external action, verified completion posting | Stable provider reference/idempotency; timeout requires reconciliation before resend |
| Secret create/rotate | Durable encrypted version, then DB reference/revision/fence | Unreferenced ciphertext reclaimable; failed commit preserves old live secret |
| Secret removal | Fence/revoke references and jobs, then eligible ciphertext cleanup | Late refresh cannot restore a source; backup expiry remains disclosed |
| Configuration edit | Expected revision + validated replacement + audit | Stale writer gets conflict; failed runtime activation stays explicit |
| Retention/export | Scoped cutoff/snapshot and idempotent progress | No deletion of unsettled dependencies or export across changed authorization |

One lock order applies to all accounting writers: unique operation claim; relevant
workspace/key policy/counter rows; API connection policy then purchase period;
wallets; request/attempt/reservation rows; journal append. Use stable ID order
within each class. Omit unneeded classes, never
reverse them. Specify exact rows, bounded lock/statement timeouts and classified
whole-transaction retries. Revalidate mutable authority/limits inside the
transaction. No provider/payment/identity/archive calls while holding these locks.

An intent plus a lease does not make a remote effect exactly-once. Recovery uses
that external system's idempotency/evidence contract. Inject failures before commit,
after commit before acknowledgement, before/after send, before observation and
before/after closure. The expected money and execution outcome must be specified
for each cut point, including when safe progress is only reconciliation.

Additional transaction boundaries for the scenario walkthroughs:

| Operation | Atomic durable boundary | External effect / retry rule |
| --- | --- | --- |
| Approve refund | Guard original refundable remainder and wallet, reserve refund funds, record operation/postings | Call merchant outside locks; unknown result queries the same reference, never refunds again blindly |
| Confirm import item | Recheck actor/device, selected identity, revision and ownership fence; commit destination binding, vault reference and item receipt together | Resolve missing acknowledgements by operation/item. Never declare OAuth ownership transferred before destination verification or resume a fenced source on timeout |
| Emit customer notice | Domain transition plus unique outbox event, or same-operation recovery of that commit | Jobs project/deliver by event/recipient identity; channel outage cannot reverse money |
| Change service mode | Expected revision, current authority/readiness guards, mode + admission epoch + audit | Dispatch rechecks fence; active work settles normally; lost acknowledgement reads same transition |
| Publish scheduled change | Immutable target revision, effective time, announcement and notification outbox | Due activation is fenced/idempotent; late worker cannot silently apply stale policy |
| Activate public service | Required current readiness scopes/versions plus verified owner transition | No paid probe inside the transaction and no frontend-only launch switch |

### Canonical execution and accounting states

The lifecycle diagram is a summary; this table owns the execution vocabulary.
`active` is a customer grouping, not another persisted terminal state. Queueing is
an optional bounded phase after reservation; nonstreaming responses may go directly
from dispatched to a terminal observation. Rejected pre-admission activity is
reported separately and never counted as a new admitted generation.

| Execution state | Meaning | Allowed next state or evidence rule |
| --- | --- | --- |
| `received` | Parsed/authenticated request awaiting admission | `admitted`, or rejection with no hold/dispatch |
| `admitted` | Policy route/bound checks passed | `reserved`, or rejection/cancellation before dispatch |
| `reserved` | Durable claim and bounded hold committed | `queued`, `dispatched`, `failed`, `cancelled` |
| `queued` | Waiting within workspace/global queue bounds | `dispatched`; deadline/revocation becomes `failed` or `cancelled` and releases hold |
| `dispatched` | Durable dispatch intent; external execution may have begun | `streaming`, `completed`, `incomplete`, `failed`, `cancelled`, `uncertain` |
| `streaming` | Observing/forwarding provider work | `completed`, `incomplete`, `failed`, `cancelled`, `uncertain` |
| `completed` | Validated successful terminal result | No repeat execution; accounting/expense evidence may reconcile independently |
| `incomplete` | Known non-complete terminal result, including evidenced truncation | Preserve reason and usage; no automatic repeat |
| `failed` | Known failed logical outcome | Preserve execution certainty and any expense; failure does not imply no execution |
| `cancelled` | Cancellation outcome established | Preserve observed usage; client disconnect alone is insufficient evidence |
| `uncertain` | External execution/outcome not established | Only new authoritative evidence may resolve outcome, never lease-expiry resend |

The durable request is inserted with the reservation; earlier stages can be
transient admission states. H09 records pre-admission rejection activity in bounded
safe diagnostics, not phantom funded requests. State changes use version-CAS and
execution fences. Separate physical attempt state/usage from logical outcome.
Late authoritative evidence may resolve uncertainty but cannot erase the original
observation, reopen closed money or re-run an already dispatched request.

Accounting states remain `none`, `held`, `held_for_reconciliation`, `settled`,
`released`. Reconciliation preserves the original finite deadline. Settlement basis
and usage completeness are separate fields, not more execution states. Settled
does not mean successfully completed; incomplete does not mean free. Customer
completion-rate denominators and filters use this mapping consistently.

### Hosted API and browser contract inventory

Reserve `/api/hosted/v1` for Hosted control/customer APIs. The existing supported
inference protocol paths remain owned by `relay-core`; do not redirect them into a
new control envelope or infer support for every `/v1/*` path. The Hosted schema is
[the implemented OpenAPI subset](../../hosted/server/openapi.yaml). The inventory
below describes the wider Hosted target, not Desktop routes.

The following are target route names. H02 fixes shared envelopes; each domain
package must specify every request/response field, permission, limit, pagination,
state/error and synthetic example before implementing its routes. No endpoint is
complete merely because this inventory names it. Below, paths omit the prefix.

| Method and path | Authority / behavior owner |
| --- | --- |
| `GET /public/config` | Anonymous allowlisted branding, supported API version, enabled customer login methods and public site entries (including Studio when offered). Visibility is not an image grant; no prices/secrets/private config. |
| `GET /public/status` | Published model, condition and matching observation time; no private capacity/customer detail and no active probe |
| `GET /public/models` | Opt-in anonymous read of all active published text prices, catalog publishers, revision/effective time and optional sourced comparisons. No grants, usage counts or supply details. |
| `POST /auth/customer/{provider_id}/begin` | Bounded login/link attempt; provider registration selected from server allowlist |
| `GET /auth/customer/{provider_id}/callback` | Configured authorization-code callback, verified one-use attempt; provider-specific contract revalidated in H06 |
| `POST /auth/customer/logout` | Customer session + CSRF; server revocation, browser state cleared |
| `GET /auth/admin/methods` | Enabled owner sign-in methods only; no linked accounts, factor state or secrets |
| `POST /auth/admin/sign-in/options`, `POST /auth/admin/sign-in/verify` | Bounded WebAuthn ceremony; verified owner role and required second factor before admin session |
| `POST /auth/admin/{provider_id}/begin`, `GET /auth/admin/{provider_id}/callback`, `POST /auth/admin/identity/finish` | Separate owner OIDC sign-in; same-origin finish consumes the callback proof and enforces active link, policy and the required second factor before admin session |
| `POST /auth/admin/second-factor/verify`, `POST /auth/admin/second-factor/cancel` | Same-origin browser-bound attempt; one-use TOTP proof and current owner authorization before admin session, or cancel without access |
| `POST /auth/admin/logout` | Separate admin session + CSRF; no customer-session substitution |
| `GET /admin/overview` | Current closed service mode, session-bound CSRF token and configured direct connection intake methods; never a combined owner and customer snapshot |
| `GET /admin/totp`, `POST /admin/totp/options`, `POST /admin/totp/{id}`, `DELETE /admin/totp/{id}` | Owner-only factor status, action-bound enrollment, required authenticator codes and explicit cancellation |
| `GET /admin/identity-links`, `POST /admin/identity-links/options`, `POST /admin/identity-links/{id}/verify` | Owner-only method status and one-use confirmation; unlink or start proof of the new identity, then complete the link through the same-origin finish endpoint |
| `GET /account` | Current workspace, session capabilities, saved display name and verified email-name fallback for email sign-in |
| `GET /account/identities`, `DELETE /account/identities/{id}` | Own verified identity links; fresh proof and remaining-method guard for removal |
| `GET /account/notifications`, `POST /account/notifications/{id}/read` | Own bounded in-app notice list and idempotent read marker; CSRF on mutation, no acknowledgement of money/incident resolution |
| `GET /account/notification-preferences`, `PATCH /account/notification-preferences` | Own revision-checked event/threshold/consent policy; cannot select another user's recipient or an unqualified channel |
| `POST /account/notification-recipient/begin`, `POST /account/notification-recipient/verify` | Optional qualified channel only; fresh customer proof + CSRF, bounded single-use verification and destination controls under HD-13 |
| `GET /models` | Workspace-authorized model/pricing projection, revisions and evidence-backed availability |
| `GET /models/status` | Customer session; bounded authorized [model history](HOSTED_TARGET.md#model-status-history). No private inventory, other workspace metrics or active checks |
| `GET /keys`, `POST /keys`, `PATCH /keys/{id}`, `DELETE /keys/{id}` | Own non-revoked masked keys, one-time issue, pause/enable and revocation. Look up a lost issuance by `operation_id` even after rotation or revocation. Reissue checks `expected_operation_id` and rotates the verifier in place, preserving ID, policy, pause and usage. |
| `GET /wallet`, `GET /wallet/entries` | Authoritative current balance and paginated posted history; holds distinguished from charges |
| `GET /payments/methods` | Customer session: enabled, eligible methods in display order, with safe IDs, labels, effective credit limits, ordered quick amounts and custom-entry availability for this channel; no credentials, drafts or merchant diagnostics |
| `POST /payments/quotes` | Own wallet and eligible method: validate the requested credit against the published amount rules and method limits. Return a bounded quote reference binding the amount-policy revision, method revision, merchant, payable amount/currency, wallet credit, applicable fees and expiry. Review does not open checkout, hold funds or post credit |
| `POST /payments`, `GET /payments`, `GET /payments/{id}` | Confirm a matching unexpired quote with `operation_id`; recover via own history (including lookup by that operation) or payment ID. Replaying a committed intent returns its status even if the original quote has since expired. History and detail indicate whether checkout can resume, without exposing a merchant checkout link |
| `POST /payments/{id}/resume` | Customer session + CSRF, own wallet only. Recheck the invoice on its original merchant binding and reference. Return the adapter-approved handoff for that same payable invoice, at the accepted amount and currency; if payability cannot be confirmed, return status without a handoff. Never create a quote, intent, invoice or wallet posting |
| `GET /payments/{id}`, `POST /payments/{id}/refund-requests` | Own payment with wallet entry ID and latest refund case; requesting cannot post a refund/credit directly |
| `POST /webhooks/payments/{provider_id}` | Selected provider's signature/merchant verification; no browser session trust |
| `GET /usage/summary`, `GET /usage/timeseries`, `GET /usage/breakdown` | Authorized filters/snapshot/coverage; independent current wallet/activity |
| `GET /usage/requests`, `GET /usage/requests/{id}` | Own paginated safe detail, localized-message key, stable code, coverage, execution/accounting status and safe next action; never the owner diagnostic DTO |
| `GET /usage/reports/{id}/csv` | Direct export of an active bounded request report with the same filters and UTC bounds; session, workspace and expiry rechecked on download |
| `POST /usage/exports`, `GET /usage/exports/{id}` | Bounded scoped CSV job/status/download; authorization checked again on download |
| `GET /requests/{id}/status` | Original workspace/key inference authority; safe duplicate/recovery status, no response replay |
| `/admin/*` | Owner session; paired Desktop only for the explicit device operation allowlist, not wildcard admin authority; action matrix and fresh-proof requirements below |
| `GET /admin/pools/activity` | Owner browser only: outstanding dispatches in the current pool grouped by serving source and model. No queue prediction, provider I/O or session renewal. |
| `GET /admin/pools/members/{id}/models` | Owner browser only: exact model IDs from the current provider catalog and checked supply for one source, with allow flags, scope and revisions. POST to the same path reads the exact receipt without applying a change. |
| `POST /admin/connections/imports`, `GET /admin/connections/imports`, `GET /admin/connections/imports/{id}` | Owner or explicitly scoped device: prepare a bounded preview, find own recent operations after a tab closes, read safe per-item state. No provider check, admission or sale on status read |
| `POST /admin/connections/imports/{id}/confirm`, `POST /admin/connections/imports/{id}/cancel` | Confirm reviewed item IDs and revision with one operation identity; cancel only uncommitted work. Reconcile ambiguous staged items before releasing a fence; a cancel cannot undo an acknowledged import |
| `GET /admin/usage/requests`, `GET /admin/usage/errors` | Owner session: retained logical requests, exclusive cursor and rolling or exact UTC bounds. The Errors read uses canonical outcomes and independent accounting/evidence issues. Scoped Desktop requires its own reduced projection. |
| `GET /admin/usage/requests/{id}` | Owner session: retained request timeline, physical attempts and live domain-derived accounting. Scoped Desktop must not receive customer-wallet/payment-management data. GET never probes/reexecutes. |
| `GET /admin/usage/updates`, `GET /usage/updates` | Session-scoped change signals; customer sees only their workspace. No session renewal, request data or identifiers. |
| `GET /admin/usage/export`, `GET /usage/reports/{id}/json` | Diagnostic JSON over the applied filters, using the owner bounds or customer's authorized report, within export bounds. |
| `GET /admin/customers/{workspace_id}`, `POST /admin/customers/{workspace_id}` | Owner browser only. Exact case state and latest receipt; POST with Origin and CSRF looks up the matching operation without applying it. No customer list. |
| `POST /admin/customers/{workspace_id}/options`, `POST /admin/customers/confirmations/{id}/verify` | Owner browser + Origin and CSRF; one-use confirmation for the reviewed workspace, revision, action and reason. |
| `GET /admin/operations/status` | Owner current condition/coverage; scoped Desktop receives only the server/pool-health summary needed by Overview |
| `GET /admin/operations/events` | Owner browser session, paginated retained job/component events; absence of events is not a health proof |
| `GET /admin/operations/diagnostic-sessions`, `GET /admin/operations/diagnostic-sessions/{id}` | Owner browser session metadata: scope, original expiry, budget consumption, state and stop reason; no raw log download or paired Desktop access |
| `POST /admin/operations/diagnostic-sessions` | Owner browser session + CSRF; find the matching start receipt without extending the capture |
| `POST /admin/operations/diagnostic-sessions/options`, `POST /admin/operations/diagnostic-sessions/{id}/verify` | Prepare and confirm the exact start in the same owner session; audited reason, finite scope/budgets and an idempotent start operation |
| `POST /admin/operations/diagnostic-sessions/{id}/stop` | Owner browser session + CSRF; idempotent stop, no capture extension or inference/payment effect; automatic expiry/revocation also enforced server-side |
| `GET /admin/operations/readiness`, `GET /admin/operations/service` | Owner browser session current checklist/mode/revision and missing prerequisites; reads do not run qualification checks; Desktop uses its reduced Overview status projection instead |
| `POST /admin/operations/readiness-checks` (planned) | Owner + CSRF; named allowlisted check, scoped operation and explicit approval of any cost/external effect; no arbitrary command/URL |
| `POST /admin/operations/service/transitions`, `POST /admin/operations/service/transitions/options`, `POST /admin/operations/service/transitions/{id}/verify` | Read the exact receipt or confirm the stored transition; revision, operation and admission fences remain in force |
| `GET /admin/operations/announcements`, `POST /admin/operations/announcements` | Owner list/create a bounded in-app service notice or a staged change referencing a valid domain revision; create requires CSRF, no automatic publication |
| `PATCH /admin/operations/announcements/{id}`, `DELETE /admin/operations/announcements/{id}` | Owner + CSRF and expected revision; edit/discard an unpublished draft only. Fanout reads the immutable published revision, never an editable draft |
| `POST /admin/notifications/{id}` | Owner + CSRF; save, discard or publish the reviewed draft, or amend or retract a manual publication with revision and operation checks |
| `GET /admin/settings/notifications`, `PUT /admin/settings/notifications` | Owner-only qualified channel policy, masked configuration and vault references; mutation requires fresh proof/CSRF/outbound-policy validation |
| `GET /admin/settings/payments` | Owner-only adapter catalog, masked connections, method order, top-up amounts, open-invoice limit and readiness. H08/H15 own draft, check, publish, reorder and disable operations: revision-checked, CSRF-protected and audited, with fresh proof for merchant or publication changes. No checkout or account credit from a settings action. |

The customer-status and inference-status surfaces can share a service projection,
not an ambiguous credential fallback. A customer session accesses its own usage;
an inference key cannot acquire account/payment/admin privileges by calling a
different path. Setup/recovery/passkey-registration and Desktop pairing endpoints
must have complete H05 ceremony specifications before exposure; none is a public
owner-reset shortcut.

Admin resource families are `/admin/connections`, `/admin/pools`, `/admin/models`,
`/admin/tariffs`, `/admin/customers`, `/admin/payments`, `/admin/usage`,
`/admin/settings`, `/admin/operations`, `/admin/audit`, `/admin/devices` and
`/admin/credentials`. H05/H07/H08/H15 enumerate each allowed verb/action, including
park/drain/trash/restore, revision conflict, secret export and fresh verification.
No generic arbitrary-SQL, arbitrary-URL fetch or generic credential-read endpoint.

H07 owns bounded start/status/complete/cancel operations for connection authorization
attempts and the connector-specific import contract under `/admin/connections`.
For SC-09, bind preview, confirmed selection, per-item result and safe status
lookup to the same actor and installation; device transfer additionally binds its
pairing and allowed destination. Persist enough nonsecret result data to reconcile
after a lost response, not a replayable credential file. H03/H07/H15 define the
durability, expiry and fencing before exposing confirmation.
They follow [provider onboarding](HOSTED_TARGET.md#server-side-provider-connection-onboarding), not
the customer/admin identity-login API; status responses expose no exchange secrets.

The [Desktop scope](HOSTED_TARGET.md#desktop-hosted-scope) is an operation and response-projection
allowlist, not access to entire resource families. H05/H07/H12/H15 and HD-12 must
specify the exact permitted reads, connection-addition/transfer and pool-membership
mutations. All other actions are denied to paired-device credentials even when
the owner could perform them through a separately authenticated browser session.

#### Owner confirmation by action

The chart below describes current write authority in the restricted installation.
Revision, target, mode and idempotency checks still apply. All web-owner writes
require the owner cookie, exact Origin and session CSRF. A paired Desktop
device cannot authorize any row.

A verified local 2FA code or a passkey sign-in without 2FA covers five minutes
in the same session. Recent verification does not slide on use. After it
expires, verify a new authenticator code or sign in again with a passkey if
2FA is off. Reauthentication never resubmits a command.
`/options` returns a stored command's `confirmation_id` and `method` or an
existing receipt. Within three minutes, `/verify` takes `{}` for
`recent_verification` or `{"code":"…"}` for `totp`, never a replacement command.

| Action | Confirmation for a new effect |
| --- | --- |
| Approve or pause customer qualification | One-use confirmation of the exact transition, candidate IDs, operation and revision. PostgreSQL records the approval in the transition receipt. |
| Suspend, reinstate or close a customer workspace | One-use confirmation of the exact workspace, revision, operation and reason in the same owner session. Closure requires a verified customer request and cannot be reversed. |
| Add or revoke an owner passkey | Recent passkey sign-in. Adding proves the new key before commit; revoking requires sign-in with a surviving key. |
| Link or unlink Google or Telegram | One-use confirmation. Linking also verifies the new identity. |
| Enable, replace or disable 2FA | Recent passkey sign-in and a new code for enabling; both codes for replacement; current code for disabling. |
| Create, approve or revoke a Desktop pairing; approve a source copy | One-use confirmation of the exact command in the same owner session. Previewing a copy needs only the owner session and CSRF. |
| Include or exclude a connection from the pool using a Desktop review | One-use confirmation of the exact device, connection, operation and reviewed revisions in the same owner session. Desktop can prepare the review, not apply it. |
| Model admission, suspension, prices, publication plans, supply policy, purchase limits and rotation | Owner session and revisioned command. |
| Add an API source | Owner session authorizes a short-lived permit for the exact upload. The worker rechecks the session and applicable source revisions. |
| Pause, resume, park, trash or restore an API source | Owner session and exact serving revision. Resume waits for accepted work to close. |
| Delete an API source permanently | Owner session and exact serving revision; only a drained source in trash can be removed. |
| Publish or disable a checkout method; approve or decline a refund | One-use confirmation of the exact checkout revision or refund case and decision in the same owner session. Save or check a checkout draft with the owner session. |
| Review and confirm referral payouts | One-use confirmation of the exact operation. Wallet routes and fees are server configuration. |
| Save, discard, send, amend or retract a service notice | Owner session and exact notice revision. |
| Start diagnostic capture | One-use confirmation of the operation, request, reason, duration and effective limits in the same owner session. Stop capture with the owner session. |
| Replace all lost owner passkeys | Separate local recovery, never a browser session or device grant. |

For qualification, the base `POST /admin/operations/service/transitions`
reconciles a matching receipt. `/options` and `/{id}/verify` prepare and apply
the stored transition. No qualification action can open live service.

Payments prepare at `POST /admin/payment-methods/options`,
`POST /admin/payments/refunds/{id}/options` or `POST /admin/referrals/options`
and confirm at `POST /admin/payments/confirmations/{id}/verify`. Commit
rechecks the owner, the reviewed operation and the applicable revision, state
and funds. Retrying an already applied operation returns its original receipt.

`POST /admin/connections/{id}/serving` applies source lifecycle changes.
Permanent removal checks the serving revision, trash and drained state.
The source lifecycle and publication `/receipt` endpoints only read the result
of the original command.

Desktop operations prepare at `POST /admin/devices/options`,
`POST /admin/source-copy/options` or `POST /admin/desktop/pool/options`.
`POST /admin/desktop/confirmations/{id}/verify` applies the stored command.
Repeating the exact command returns its receipt
without renewing the grant or repeating the effect. Pool review rechecks device,
source and pool revisions at commit. Source-copy commit rechecks pairing
authority and both deadlines under the vault transaction.

`POST /admin/notifications/{id}` checks the notice revision and on publication records the
eligible audience and publication receipt together. Diagnostic starts prepare at
`POST /admin/operations/diagnostic-sessions/options` and verify at
`POST /admin/operations/diagnostic-sessions/{id}/verify`. Commit rechecks the
active request and capture bounds. Preparing
a diagnostic capture has no effect. Retrying an identical committed operation returns
its receipt, with the original capture ID and deadline where applicable.

#### Control API wire rules

- Successful object responses use `{data, meta}`. `meta` includes `request_id` and
  `api_version`; paginated/report responses additionally expose applicable cursor,
  `as_of`, normalized filters, coverage/completeness and metric revision. Specify
  absent versus null per field. Do not require report metadata on unrelated routes.
- Errors use `{error: {code, message, request_id, retryable, field_errors?}}` with
  stable machine codes and safe human text. Field errors never echo secrets/bodies.
  Inference keeps its protocol-specific envelope and the documented idempotency codes.
- Use 400 for malformed input, 401 for missing/invalid authentication, 403 for
  authenticated denied actions, 404 for absent or unauthorized object lookup,
  409 for revision/state/idempotency conflicts, 429 for bounded limits and 503 for
  unavailable dependencies/capacity. Each route fixes its exact cases; errors never
  become empty successful charts or an HTML frontend fallback.
- Monetary/counter strings follow HC-02; prices carry tariff/rounding revisions.
  Cursor pagination has a deterministic `(created_at, id)` tie-breaker, enforced
  page bounds and a scope/filter-bound cursor. No unbounded `all=true` query.
- Mutations validate server-side scope, CSRF, state and expected revision. Payment,
  refund and other effectful retries have durable operation identities. A repeated
  key-issuance operation cannot reveal an old secret or silently create extra keys.
- Sensitive responses use `Cache-Control: no-store`. Scrub query strings on auth
  callback paths; authorization codes must not enter edge/application/access logs.
  Redirect destinations are allowlisted same-origin paths, never arbitrary URLs.
- Use distinct Secure/HttpOnly customer/admin cookies with no parent-domain scope.
  Fix exact cookie names/paths/SameSite/CSRF transport in H05/H06; callbacks must be
  tested with the selected flow rather than weakened to wildcard credentialed CORS.
- Export CSV cells as data, neutralize spreadsheet-formula injection, enforce row,
  byte, time and expiry bounds, and recheck account/authorization on retrieval.
  No public permanent download URL or raw request/response content.

For every route above, H02 and its domain package complete a field-level contract
before code: JSON name/type/required/null/default, range/length/enum, source of truth,
visibility, example and each status/code. Control mutations specified with durable
operation identities bind an opaque UUID `operation_id` to normalized input and
caller scope; conflicting reuse returns 409, not a second effect. Inference retains
its `Idempotency-Key` contract; auth ceremonies, provider webhooks and idempotent
read markers keep their own challenge/event/object identities. Revisioned mutations
name `expected_revision`, rejected before effects when stale. Define lost-response
recovery for success and unknown outcomes.
Unknown optional capabilities render unavailable, never silently activate a channel,
test, model or recovery action. Schema examples use synthetic IDs and no secrets.

### Configuration and local data placement

The planned non-secret configuration file is
`/etc/zenith-relay-hosted/config.toml`; the Linux application data root is
`/var/lib/zenith-relay-hosted`. These are Hosted defaults, not changes to the
Desktop data directory. Host and container paths are mapped explicitly
in the deployment recipe. Never migrate existing SQLite or vault data on startup.

| Configuration boundary | Target names and validation |
| --- | --- |
| Bootstrap path | `ZENITH_RELAY_HOSTED_CONFIG`; path to typed configuration, fail clearly when missing/invalid |
| Database credential | `ZENITH_RELAY_HOSTED_DATABASE_URL_FILE`; restricted runtime file, no credential in committed TOML or logs |
| Vault key | `ZENITH_RELAY_HOSTED_VAULT_KEY_FILE`; versioned independently recoverable key; wrong/missing key fails closed |
| Digest key | `ZENITH_RELAY_HOSTED_DIGEST_KEY_FILE`; separate purpose/version for keyed request/token digests; rotation must preserve open claims |
| Server | `server.bind`, `server.public_origin`, `server.trusted_proxy_cidrs`; explicit HTTPS origin and bounded trusted proxy set |
| Database | `database.max_connections`, `connect_timeout_ms`, `lock_timeout_ms`, `statement_timeout_ms`; bounded independently of stream count |
| Owner authentication | `auth.admin_rp_id`, `admin_origins`; fixed origin/RP binding and documented recovery path |
| Admission | `limits.global_concurrency`, `workspace_concurrency`, `workspace_queue_length`, `queue_wait_seconds`, `prepared_body_bytes`, `request_duration_seconds`; positive finite qualified bounds |
| Accounting | `accounting.reconciliation_seconds`, `estimation_policy_version`; finite deadline, published policy, no implicit overdraft |
| Workers | `workers.concurrency`, `lease_seconds`, `max_attempts`, `max_backoff_seconds`; explicit job-kind overrides and jitter policy |
| Continuations | `continuations.payload_enabled`, `payload_ttl_seconds`, `session_bytes`, `workspace_bytes`, `global_bytes`; default disabled, no unlimited global bound |
| Retention | `retention.request_days`, `aggregate_days`, `log_days`, `audit_days`; defaults from initial data policy, reviewed financial policy separate |
| Notice retention/delivery | `retention.notice_days` = 30, `notification_delivery_days` = 14; `notifications.max_attempts`, `max_backoff_seconds`, `delivery_ttl_seconds`, `fanout_batch_size`, `cooldown_seconds` require finite qualified values; external delivery disabled without a qualified channel |
| Service changes/readiness | `service.change_notice_seconds` defaults to 86400 for ordinary increases/removals, subject to reviewed terms; `readiness.check_validity_seconds` is a typed per-check map; persistent service mode is never overwritten from TOML on restart |
| Outage access | `operations.outage_contact`; validated public destination independently reachable without this backend, tested before public activation |
| Abuse/outbound policy | `abuse.login_window_seconds`, `login_max_attempts`, `registration_max_attempts`, `counter_ttl_seconds`, `max_counter_entries`; `network.outbound_policy`; positive finite limits and purpose-scoped destination/redirect/credential rules, no implicit unrestricted fetch |
| Normal diagnostics | `diagnostics.event_max_bytes`, `queue_max_events`, `queue_max_bytes`, `ingest_events_per_second`, `storage_max_bytes`; positive finite bounds qualified in H16; optional detail sheds load, mandatory financial/audit evidence follows its own durability rules |
| Extended capture | `diagnostics.capture.default_seconds` = 600, `max_seconds` <= 1800 (default 1800), `max_active_sessions` = 1 for launch; `max_events`, `max_bytes`, `max_events_per_second` required finite qualified bounds; missing capture bounds disable capture, never normal error reporting |
| Public presentation | `branding.name`, `locale`, `logo`, `support_url`, `terms_url`, `privacy_url`; typed/escaped allowlisted public projection |

Every setting needs type/unit, allowed range, required/default value, secrecy,
reload/restart behavior and invalid-input example before its package implementation.
Use documented launch defaults where already specified; measured global/output/
duration values remain required deployment inputs, not guessed numbers. Database,
vault key, digest key, RP ID and public origin changes require an explicit migration
or restart/revalidation procedure; no silent hot reload of identity boundaries.
Capture duration must be positive and no greater than the configured hard maximum.
Invalid configured limits fail validation; missing optional-capture budgets make
capture visibly unavailable with a safe reason. Capture controls cannot override
the installation's normal diagnostics/storage ceiling or enable payload recording.

PostgreSQL data lives in its private persistent volume, not under frontend assets.
Application vault generations/manifests live in the protected data root; optional
continuation payloads have a separate encrypted, bounded namespace. Secret material
never lives in `hosted/web/`, images, backups of plaintext config or command-line arguments.
Rotating a secret creates a new reference/version before changing live consumers.
Provider/login/payment secrets are delivered through the audited vault boundary,
not copied into the public runtime configuration.

### Design decisions that must not be guessed

The role below owns the answer; one person may fill several roles. Record the
responsible person, exact scope, revision, evidence reference and when it must
be rechecked. A design choice can unblock writing its adapter; only verified
results can authorize real use. Fixture values are not decisions for a real
installation. Stage numbers refer to the [delivery stages](../roadmaps/HOSTED.md#delivery-stages).

| Decision | Accountable role | Required answer or evidence | First gated use; behavior if missing |
| --- | --- | --- | --- |
| HD-01 | Installation operator | Document the basis for shared paid use of the exact credential class, provider/product, route and region; record review conditions. A working personal login is not evidence. | Assess feasibility at H00. Before H07 real paid qualification or any sale, exclude each unapproved scope. Changing the proposed first offer requires a product decision. |
| HD-02 | Operator responsible for payments | Select the installation's merchant accounts; verify quote/currency, payment evidence, idempotency, refund/dispute and receipt behavior for each offered method, environment and channel. | Before implementing a real H08 adapter; before public funding, demonstrate funding and refund for its offered scope. A bot template or merchant credential alone does not qualify it. |
| HD-03 | Identity/security lead | Select maintained WebAuthn/OIDC/TOTP libraries. Specify RP/origin, cookie/CSRF, second-factor replay protection and recovery; verify issuer, subject and callback contract for each login method and realm. | Stage 2 H05 needs the owner ceremony; stage 3 H06 needs its fixture identity contract. Optional owner methods and 2FA can follow in stage 4; enable only after separate qualification. |
| HD-04 | Persistence lead; finance owner approves postings | For each new migration specify fields, tenant keys, uniqueness, indexes, deletion and upgrade. For each money operation specify balanced postings and recovery; decide how spent-fund reversals become obligations. | Stage 2 H02 needs only its own schema. H06 registration needs the H04 empty-wallet transaction; H04/H08 must resolve the affected postings before money moves. Unresolved reversals block real funding, not bootstrap. |
| HD-05 | Security/storage lead | Verify the Desktop vault primitive or its extraction against protected generations, commit cut points, key/digest rotation and a compatible recovery manifest. | Before H03 writes protected material. H16 must recover it on an isolated host before launch; an unavailable key cannot enable dispatch. |
| HD-06 | Accounting lead; core lead supplies sizing evidence | For the exact offered operation/band prove post-expansion input and finite output bounds, disjoint usage components, pricing vectors and disclosed missing-usage/estimate policy. | Stage 3 H09/H10 uses known fixture bounds and tariff. No real paid variant until its bounds and settlement are proven; an unqualified media/tool path stays closed. |
| HD-07 | Operations lead | Define finite body, queue, member/global, duration, job and report/export limits. Measure them under the workload and failure recovery the operator intends to support. | H09/H10/H12 enforce finite limits even on a test installation. H16/H17 need measurements before publishing capacity or opening traffic; the stage 1 one-slot fixture is not a capacity claim. |
| HD-08 | Control API lead with web/client owner | For each exposed operation fix actor, fields, errors, cookies/scopes, version compatibility and, for mutations, idempotency/recovery semantics. Identify supported clients and transports. | H02/H13 must agree on the first public read in stage 2; later handlers qualify their own DTOs and clients. Unspecified methods stay unregistered, not forwarded. |
| HD-09 | Installation operator with finance/privacy review | Identify the operator, jurisdiction, support contact, refund terms, retention/deletion duties and what customers must see before paying. Review the actual service and merchant; no universal period or policy is assumed. | Before enabling H12 financial purge or H17 commercial launch. No real customer onboarding or funds on the strength of sample terms. |
| HD-10 | Release/operations lead | Pin compatible artifacts and schema, origins, paths, trusted edge/outbound policy and secret delivery for the intended deployment. | Stage 2 H02 fixes its local bootstrap pair/config. H16 verifies the actual edge and packaging before real qualification; no public exposure with development defaults. |
| HD-11 | Recovery operator | Supply independently recoverable off-host backup/key references. Demonstrate isolated restore, revocation replay and reconciliation of payments and dispatches beyond the restore point; measure loss/time. | H16/H17 before paid launch or reopening after restore. Without proof, keep public admission closed and reconcile existing obligations. |
| HD-12 | Relay core/Desktop lead; web lead verifies parity | Map supported credential families, local-pool controls and Desktop pairing versions to exact permitted server operations/projections. Specify how unsupported transfer or an unresolved proxy is refused. | H01 starts with a static fixture only. Before H05/H07/H12/H15 expose an actual connector, paired read, import or mutation, prove that slice and deny all others. |
| HD-13 | Operator responsible for notifications | If external delivery is offered, verify recipients/consent, allowed template fields, delivery/idempotency, bounded retries and retention with that channel. | Before H06/H12 send an external customer notice; otherwise leave the channel off. In-app notices and independent operator alerts do not depend on it. |
