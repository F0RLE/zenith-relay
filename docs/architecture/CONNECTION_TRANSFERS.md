# Moving accounts and copying API sources

Switching between Desktop and Hosted never synchronizes inventory. Choose an
operation by what must happen to the original connection:

| Operation today | Authority | Original | Destination |
| --- | --- | --- | --- |
| [Move an account](#local-account-move) in either direction | Windows Desktop, embedded owner session, trusted HTTPS localhost workspace, `local-account-workspace`, compatibility mode | Stops serving before transfer. Only a confirmed rejection or cancellation can restore it. | Saved in Connections, not admitted to the pool. |
| [Copy a static API source](#static-api-source-copy) to Hosted | Compatibility mode, paired Desktop and one explicit owner approval per source | Unchanged | A saved source; it still needs route verification, pricing and admission. |
| [Import a file](CONNECTION_LIFECYCLE.md#account-bundles-and-linked-authorizations) | The destination's import policy | Unchanged | Import rules apply. A file is not a move receipt or evidence of exclusive refresh ownership. |

Neither native operation implements [remote account transfer](#future-remote-transfer).
An account is not an API source, and signing in to the owner panel does not
pair the installation.

## Local account move

### Boundaries

- [Core](../../crates/relay-core/src/accounts/handoff.rs) owns the batch,
  selection expansion, limits, identity validation, reservations and receipt
  fingerprint. Count **connections**, including linked methods: 1–32 per
  operation. The native request is bounded at 3 MiB. Never split a card.
- The [launcher](../../desktop/src-tauri/src/launcher/hosted_device/account_move.rs)
  checks the current embedded view and trusted origin. The
  [server router](../../hosted/server/src/auth/local_accounts.rs) registers
  the native channel only for the local build **and** local origin.
  [Hosted](../../hosted/server/src/auth/local_accounts/handoff.rs) requires the
  owner, rejects browser requests and checks the workspace ID. A native
  request header is not a device proof. Strict mode rejects the availability
  check before Desktop parks a card. Each command checks the policy again;
  a successful status check is not a lasting grant.
- The [shared UI](../../shared/frontend/accounts/transfer/accountMove.ts)
  counts methods and maps errors. The [Desktop adapter](../../desktop/frontend/src/features/relay/api/accountMove.ts)
  and [embedded adapter](../../hosted/web/src/features/owner/accounts/transfer/useNativeAccountMove.ts)
  submit selections, not credential bundles. Only the native hosts own storage,
  authentication and the decision to commit.

The selection includes linked sign-ins, selected method, issuing client,
refresh state, SIWC registration where applicable, effective proxy, notes,
per-account model settings, quota and pricing. It excludes browser storage,
cookies, client attachments, active requests, usage history and pool-wide
configuration. Saved limits or prices do not grant permission to spend.

### Commit and recovery

1. Resolve the selection under the source inventory lock. Reject conflicting
   identities, stale selections, active work and unsettled renewals. Reserve
   enough space for rollback. Desktop protects trashed identities without
   counting them as active places. Hosted compares both the method and
   identity in addition to rejecting duplicate IDs.
2. [Desktop to Hosted](../../desktop/src-tauri/src/local_pool/account_move.rs):
   persist the protected job and retire the source group before sending.
   Hosted validates the entire batch and commits inventory and receipt
   together. Desktop removes obsolete browser profiles only after confirmation
   of the exact committed selection. A rejection restores the original
   membership and order.
3. [Hosted to Desktop](../../hosted/server/src/auth/local_accounts/handoff.rs):
   park the original rows and links before returning the batch. Desktop
   persists installation progress before acknowledging completion. Do not
   release parked rows while installation is partial or its outcome unknown.
4. After interruption, reconnect to the same workspace and resume the same
   operation. Check the saved selection and fingerprint, not the current
   inventory. A lost reply is not a rejection. An older pending operation may
   finish or roll back with its original links; this is not permission to
   create a new conflicting batch.

See [operator steps](../../hosted/server/SUPPLY.md#local-account-workspace).
New transfers do not inherit pool membership in either direction. Restoring
the original after a rejection is a different operation.

## Static API source copy

The [Desktop copy adapter](../../desktop/src-tauri/src/local_pool/hosted_copy.rs)
creates a review without secrets. The owner approves each eligible row. The
separate [transfer worker](../../hosted/server/src/transfers.rs) stores the
approved source and route, not a user wallet or session. A missing reply is
resolved by checking the original operation. The [vault](../../hosted/server/src/vault/source_copy.rs)
checks compatibility mode on status and again in the commit transaction.
Strict mode blocks both, including reads of saved receipts. Resolve outstanding
operations before switching. Do not resend a key to discover whether the first
commit succeeded.

The assigned proxy or explicit direct route belongs to the source. The common
account proxy is not an API-source fallback. Sharing requires the same validated
configuration, not just a matching host and port. A local connectivity result
does not verify the route from Hosted. The [operator guide](../../hosted/server/SUPPLY.md#copy-desktop-api-sources)
owns pairing, review, expiry, receipt lifetime and worker configuration.

## Verification

| Change | Regression to run |
| --- | --- |
| Card expansion or capacity | `accounts::handoff` in Core; `handoff_reservation_boundary_keeps_space_and_rejects_a_reused_identity` in both [Desktop](../../desktop/src-tauri/src/local_pool/account_move/tests.rs) and [Hosted](../../hosted/server/src/auth/local_accounts/handoff/tests.rs). |
| Commit or recovery | In those suites cover lost commit and finish, partial installation, rejection, browser cleanup, stale links and restart. Assert one active owner and no automatic admission. |
| Availability | [Inventory contract](../../hosted/server/src/auth/local_accounts/pool/operations/recovery_tests.rs) in ordinary Hosted and `local-account-workspace`, each with local and nonlocal origins. Check owner, device and workspace separately. |
| Selection or resume UI | [Shared scenario](../../shared/frontend/test-fixtures/accountActions.ts) through [Desktop](../../desktop/frontend/tests/e2e/accounts/account-transfer.spec.ts) and [embedded Hosted](../../hosted/web/tests/e2e/application/hosted-account-export.spec.ts). Mocked IPC is not a native WebView test. |
| Static copy | [Desktop source copy](../../hosted/server/tests/desktop_source_copy.rs) with a disposable installation. Check strict denial before and after approval, the reviewed route and unresolved outcomes in compatibility mode. |

## Future remote transfer

These are requirements, not a supported remote OAuth workflow.

1. Declare support per connector and issuing client. Otherwise require a new
   sign-in at the destination. Default static sources to `copy`; for eligible
   accounts use `stage_and_drain`, with a single refresh owner.
2. Preview the installation, input revision, selected connections, settings,
   omitted fields, required sign-ins, conflicts and [proxy dependencies](#proxy-dependencies).
   Map IDs explicitly. Validate model and rotation settings in Core. Do not
   overwrite catalog order or unrelated rules. A reference price or purchase
   cost is not a retail tariff.
3. Confirm the preview. Stage the selected connection and its route together.
   Transfer protected material only to destination storage over authenticated
   HTTPS. Keep it out of previews, manifests, logs, audit events and diagnostics.
   Do not transfer wallets, customer keys, sessions, usage or conversation state.
4. Recheck the revision, drain the former owner, apply and record per-item
   results. Reconcile uncertainty by operation ID before retry or rollback.
   Restore only if no destination owner became active; use the latest verified
   credential generation. On success keep the original drained until verified
   completion and explicit confirmation. Apply the same rules in reverse.
5. Before enabling a connector, test concurrent changes, stale approvals, a lost
   reply on either side of commit, restart, unavailable proxy, rollback and an
   unsupported client. Verify the destination can operate without Desktop and
   the old owner cannot resume independently.

### Proxy dependencies

Preserve explicit direct routing, assigned proxies and inherited account
proxies. Resolve inheritance at the source and bind the effective route
explicitly at the destination. Do not replace either common proxy or move
unrelated bindings. Map one shared configuration once, including its selected
bindings; do not equate different authentication at the same address.

Use the persisted binding for inference, discovery, quota checks and renewal.
Verify network policy and reachability from the destination, including loopback
and LAN addresses. Missing secrets, unresolved mappings, unsupported routes
and failed checks must keep the connection out of service. Never silently
fall back to direct traffic. A route change requires another preview and
confirmation.
