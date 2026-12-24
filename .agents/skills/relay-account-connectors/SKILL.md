---
name: relay-account-connectors
description: Add, review, or repair Relay provider sign-in, reauthentication, or account bundle import/export. Excludes API-key-only setup, UI copy, and Zenith product-user login.
---

# Relay account connectors

Implement a supported provider account connection from authorization through
durable credential storage. Successful sign-in and pool admission are separate
operations.

Use [connections and discovery](../../../docs/architecture/CONNECTION_LIFECYCLE.md#connections-discovery-and-metadata)
for the current contract and
[CONTRIBUTING.md](../../../docs/CONTRIBUTING.md#account-connector-references) for
development guidance. For provider API work, also follow its official contract
workflow.

## Establish the provider contract

- For a new flow or contract change, establish the provider, issuing OAuth
  client, principal/workspace identity, grant, scopes, endpoints, redirect,
  expiry, and renewal method. For a local fix, inspect the affected validation
  and state invariants. Require provider permission for the issuing client and
  distinguish documented support from observed private behavior.
- For a targeted implementation comparison, use the matching provider in
  [implementations.md](references/implementations.md#login-and-import).
  Record its inspected commit and paths and compare against the official
  contract. Use local source for callback/state fixes. New API's product-user OAuth is unrelated
  to provider account credentials.
- Start at the shared [ChatGPT connector](../../../crates/relay-core/src/providers/chatgpt/connector/):
  `oauth/` owns exchange, `oauth_flow/` owns durable claims, completion and
  cancellation. Desktop adapts these in
  [OAuth commands](../../../desktop/src-tauri/src/local_pool/commands/oauth/)
  and [attempt storage and listeners](../../../desktop/src-tauri/src/local_pool/accounts/oauth_flow/).
  Reuse the lifecycle primitives, not an unrelated provider's credential type.

## Extend the existing lifecycle

- Bind each attempt to its provider/client, random state, PKCE S256 verifier,
  redirect, expiry, and optional target account. New native authorization-code
  flows follow RFC 8252's external-user-agent contract. Treat an existing
  provider-specific flow separately; do not broaden its behavior implicitly.
- Validate completion in Rust. Loopback listeners bind only loopback; a random
  port fallback is valid only when the provider permits it. Manual callbacks
  pass the same validation as browser callbacks, including duplicate parameters,
  exact redirect and state. Cancellation, expiry, and an already consumed
  attempt fence later callbacks and token replies.
- Device authorization has its own state machine. Respect the provider interval
  and lifetime, distinguish pending from success, and increase the interval on
  `slow_down`. Stop on denial, expiry, or cancellation. Do not apply one
  provider's HTTP-status polling convention to another.
- Validate the token response before replacing credentials. Retain the issuing
  client for refresh, import, and export. Decoded JWT claims
  are unverified hints unless validated under the provider's identity contract.
  Missing expiry or refresh support stays explicit.
- Reauthenticate only the intended principal and client. A stable provider user
  ID takes precedence over a changed email. Preserve notes, account ID, proxy,
  model rules, operator settings, and membership; apply credentials through
  the existing lock, checkpoint, revision, and conditional rollback owners.
- A Desktop card can select among distinct saved grants. Follow
  [account route commands](../../../desktop/src-tauri/src/local_pool/commands/account_routes.rs)
  for identity checks, ambiguity handling and saved-grant reuse before starting
  OAuth. Editable notes and account labels do not establish identity.
- Store secrets through the Desktop credential store and protected vault.
  Renderer snapshots and diagnostics receive redacted status. Browser profiles
  and cookies stay outside the account importer.

## Account bundles

Use the [bundle and linked-authorization contract](../../../docs/architecture/CONNECTION_LIFECYCLE.md#account-bundles-and-linked-authorizations).
The shared [import](../../../crates/relay-core/src/accounts/import/) and
[export](../../../crates/relay-core/src/accounts/export/) codecs own the document.
Desktop [import sessions](../../../desktop/src-tauri/src/local_pool/accounts/import_session/)
and [orchestration](../../../desktop/src-tauri/src/local_pool/accounts/import_orchestrator/)
own preview/confirm, proxy selection and reconciliation;
[protected transfer](../../../desktop/src-tauri/src/local_pool/accounts/protected_transfer.rs)
wraps the document without changing its grant semantics.

- Export each selected connection's own credentials. Include the group's saved
  notes only by opt-in. On import, group/selection hints can narrow admission but cannot link
  grants, switch an existing card or override a saved proxy.
- An imported SIWC registration needs fresh authorization before token use,
  refresh, discovery or admission. Do not treat a copied refresh grant as a
  second active session.
- Hosted [development preview](../../../hosted/web/README.md) creates synthetic
  rows. The [local account workspace](../../../hosted/server/SUPPLY.md#local-account-workspace)
  is an opt-in localhost development build. Test [standard Hosted sign-in](../../../hosted/server/SUPPLY.md#server-account-supply)
  separately, including the configured issuer, owner approval and vault.
  [Desktop-to-Hosted API source copy](../../../hosted/server/SUPPLY.md#copy-desktop-api-sources)
  is a separate operation.

## Establish acceptance

Use [acceptance.md](references/acceptance.md) for the affected login or import
path. Check which grant was saved and which account changed, not just whether
the callback succeeded.

When pool execution or renewal changes, use the
[pool lifecycle skill](../relay-account-pool-lifecycle/SKILL.md).
Update the existing contract and localized Help only for implemented behavior.
Preserve source attribution and license terms for reused code.
